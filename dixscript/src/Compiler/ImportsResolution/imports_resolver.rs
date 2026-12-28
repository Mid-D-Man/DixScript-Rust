// ============================================================================
// NOTICE: Full documentation, design decisions, and fix history for this file
// live in docs/dixscript/compiler.md, section "Compiler/ImportsResolution/imports_resolver.rs"
// ============================================================================
//! Recursive import resolution with cycle detection and cloud download.


use std::collections::{HashMap, HashSet};
use std::path::Path;
// Only referenced from the native variant of read_local_file_sync below —
// gating it avoids an unused-import warning on wasm32 (clippy CI runs with
// -D warnings, turning that into a hard failure). Same reasoning as the
// CloudProviderFactory gate just below.
#[cfg(not(target_arch = "wasm32"))]
use std::fs;
use crate::Compiler::AST::arena::Document;
use crate::Compiler::AST::*;
use crate::Compiler::Core::{
    ConfigSectionHandler,
    DebugMode,
    ErrorHandlingStrategy,
    GeneralAstEnhancer,
    GeneralParser,
    GeneralSemanticAnalyzer,
    OperationalSettings,
};
use crate::Compiler::Core::Tokenizer::Tokenizer;
use crate::Compiler::Core::Tokenizer::config_token_splitter::split_config_compact;
use crate::Compiler::Utilities::{FunctionSignature, ParameterInfo, QuickFunctionInfo, SymbolTable};
use crate::Compiler::Utilities::symbol_table::ImportedNamespace;
use crate::ErrorManager::{DebugConfig, ErrorManager, ImportsResolutionErrorType};
use super::{HashVerifier, CloudFileCache};
// Only referenced from the native + cloud-import variant of
// download_cloud_file_sync below — gating the import too avoids an
// unused-import warning (clippy CI runs with -D warnings) on wasm32 *and*
// on any native build with cloud-import disabled, since CloudProviderFactory
// itself is only re-exported from ImportsResolution/mod.rs under that same
// combined condition.
#[cfg(all(not(target_arch = "wasm32"), feature = "cloud-import"))]
use super::CloudProviderFactory;

/// An imported file as `read_and_parse_raw` returns it: the document the parser built, which the
/// semantic analyzer and the enhancer read and the enhancer changes in place, or nothing for a file
/// with no content. No owned tree is exported from it.
enum ParsedImport {
    Empty,
    Document(Document),
}

impl ParsedImport {
    /// The input of the recursion for this file. `empty` stands in for the owned tree of a file with
    /// no content.
    fn input<'s>(&'s mut self, empty: &'s DixScript) -> ImportInput<'s> {
        match self {
            ParsedImport::Empty        => ImportInput::Owned(empty),
            ParsedImport::Document(d)  => ImportInput::Parsed(d),
        }
    }
}

/// What the recursion works on for one imported file: an owned tree that the caller of
/// [`ImportsResolver::resolve_imports`] parsed, or a document this resolver parsed.
enum ImportInput<'s> {
    Owned(&'s DixScript),
    Parsed(&'s mut Document),
}

impl ImportInput<'_> {
    /// The `@IMPORTS` section of the file, which both forms hold as the same owned type.
    fn imports(&self) -> Option<&ImportsSection> {
        match self {
            ImportInput::Owned(ast)      => ast.imports.as_ref(),
            ImportInput::Parsed(document) => document.imports.as_ref(),
        }
    }
}

/// What an imported file contributes to its namespace once it has been analyzed and enhanced: the
/// enhanced `@QUICKFUNCS` section and the `@ENUMS` section, as owned types.
struct EnhancedImport {
    quick_functions: Option<QuickFuncsSection>,
    enums:           Option<EnumsSection>,
}

pub struct ImportsResolver<'a> {
    symbol_table:         &'a mut SymbolTable,
    operational_settings: &'a OperationalSettings,
    error_manager:        ErrorManager,
    debug_config:         DebugConfig,
    cloud_cache:          CloudFileCache,
    visiting:             HashSet<String>,
    visited:              HashSet<String>,
    import_stack:         Vec<String>,
}

impl<'a> ImportsResolver<'a> {
    pub fn new(
        symbol_table:         &'a mut SymbolTable,
        operational_settings: &'a OperationalSettings,
    ) -> Self {
        Self::new_with_error_manager(
            symbol_table,
            operational_settings,
            ErrorManager::get_shared_instance(),
        )
    }

    pub fn new_with_error_manager(
        symbol_table:         &'a mut SymbolTable,
        operational_settings: &'a OperationalSettings,
        error_manager:        ErrorManager,
    ) -> Self {
        let debug_config = DebugConfig::from_debug_mode(error_manager.get_debug_mode());
        let cloud_cache  = CloudFileCache::new(error_manager.clone());

        ImportsResolver {
            symbol_table,
            operational_settings,
            error_manager,
            debug_config,
            cloud_cache,
            visiting:     HashSet::new(),
            visited:      HashSet::new(),
            import_stack: Vec::new(),
        }
    }

    // ── Primary entry point ───────────────────────────────────────────────────

    pub fn resolve_from_imports_section(
        &mut self,
        imports_section: &ImportsSection,
        base_dir:        &str,
    ) -> bool {
        if imports_section.imports.is_empty() {
            if self.debug_config.is_enabled {
                self.error_manager.log_debug("[ImportsResolver] No imports to resolve");
            }
            return true;
        }

        self.error_manager.log_info_with(|| format!(
            "[ImportsResolver] Resolving {} top-level import(s) from '{}'",
            imports_section.imports.len(),
            base_dir,
        ));

        self.visiting.clear();
        self.visited.clear();
        self.import_stack.clear();

        let mut success = true;

        for import in &imports_section.imports {
            let resolved_path = if import.is_cloud_import {
                import.path.clone()
            } else {
                Self::resolve_path(base_dir, &import.path)
            };

            if self.debug_config.is_enabled {
                self.error_manager.log_debug_with(|| format!(
                    "[ImportsResolver] Loading '{}' from '{}'",
                    import.alias, resolved_path,
                ));
            }

            let mut parsed = match self.read_and_parse_raw(import, &resolved_path) {
                Ok(a)  => a,
                Err(e) => {
                    self.error_manager.log_error_with(|| format!(
                        "[ImportsResolver] Failed to load '{}': {}",
                        import.alias, e,
                    ));
                    if self.operational_settings.error_handling_strategy
                        == ErrorHandlingStrategy::Halt
                    {
                        return false;
                    }
                    success = false;
                    continue;
                }
            };

            let empty_tree = DixScript::new();
            if !self.resolve_import_recursive(&import.alias, parsed.input(&empty_tree), &resolved_path) {
                self.error_manager.log_error_with(|| format!(
                    "[ImportsResolver] Failed to resolve '{}'",
                    import.alias,
                ));
                if self.operational_settings.error_handling_strategy
                    == ErrorHandlingStrategy::Halt
                {
                    return false;
                }
                success = false;
            }
        }

        let error_count = self.error_manager.get_imports_resolution_errors().len();
        if error_count > 0 {
            self.error_manager.log_warning_with(|| format!(
                "[ImportsResolver] Resolution completed with {} error(s)",
                error_count,
            ));
            if self.operational_settings.error_handling_strategy == ErrorHandlingStrategy::Halt {
                return false;
            }
        } else if self.debug_config.is_enabled {
            self.error_manager
                .log_info("[ImportsResolver] All top-level imports resolved successfully");
        }

        success
    }

    // ── Legacy entry point ────────────────────────────────────────────────────

    pub fn resolve_imports(
        &mut self,
        parsed_imports: &HashMap<String, (String, DixScript)>,
    ) -> bool {
        if parsed_imports.is_empty() {
            if self.debug_config.is_enabled {
                self.error_manager.log_debug("[ImportsResolver] No pre-parsed imports to resolve");
            }
            return true;
        }

        self.error_manager.log_info_with(|| format!(
            "[ImportsResolver] Resolving {} pre-parsed import(s)",
            parsed_imports.len()
        ));

        if self.debug_config.is_enabled {
            let stats = self.cloud_cache.get_statistics();
            self.error_manager.log_debug_with(|| format!(
                "[ImportsResolver] Cache statistics: {}", stats
            ));
        }

        self.visiting.clear();
        self.visited.clear();
        self.import_stack.clear();

        let mut success = true;

        for (alias, (absolute_path, ast)) in parsed_imports {
            if self.debug_config.is_enabled {
                self.error_manager.log_debug_with(|| format!(
                    "[ImportsResolver] Resolving import '{}' from '{}'",
                    alias, absolute_path
                ));
            }

            if !self.resolve_import_recursive(alias, ImportInput::Owned(ast), absolute_path) {
                self.error_manager.log_error_with(|| format!(
                    "[ImportsResolver] Failed to resolve import '{}'",
                    alias
                ));
                if self.operational_settings.error_handling_strategy
                    == ErrorHandlingStrategy::Halt
                {
                    return false;
                }
                success = false;
            }
        }

        let error_count = self.error_manager.get_imports_resolution_errors().len();
        if error_count > 0 {
            self.error_manager.log_warning_with(|| format!(
                "[ImportsResolver] Resolution completed with {} errors",
                error_count
            ));
            if self.operational_settings.error_handling_strategy == ErrorHandlingStrategy::Halt {
                return false;
            }
        } else {
            self.error_manager
                .log_info("[ImportsResolver] Successfully resolved imports");
        }

        success
    }

    // ── Recursive resolution ──────────────────────────────────────────────────

    fn resolve_import_recursive(
        &mut self,
        alias:         &str,
        input:         ImportInput<'_>,
        absolute_path: &str,
    ) -> bool {
        let normalized_path = if Self::is_cloud_url(absolute_path) {
            Self::strip_query_parameters(absolute_path)
        } else {
            match std::fs::canonicalize(absolute_path) {
                Ok(p)  => p.to_string_lossy().to_string(),
                Err(_) => absolute_path.to_string(),
            }
        };

        if self.visiting.contains(&normalized_path) {
            let cycle_path  = self.build_cycle_path(&normalized_path);
            let cycle_chain = self.build_cycle_chain_list(&normalized_path);

            self.error_manager.add_imports_resolution_error(
                ImportsResolutionErrorType::CircularDependency,
                format!("Circular dependency detected: {}", cycle_path),
                alias.to_string(),
                Some(absolute_path.to_string()),
                Some(normalized_path.clone()),
                Some(cycle_chain),
                0, 0, None,
            );
            return false;
        }

        if self.visited.contains(&normalized_path) {
            if self.debug_config.is_enabled {
                self.error_manager.log_debug_with(|| format!(
                    "[ImportsResolver] Import '{}' already resolved, skipping",
                    alias
                ));
            }
            return true;
        }

        self.visiting.insert(normalized_path.clone());
        self.import_stack.push(normalized_path.clone());

        let result = self.resolve_import_inner(alias, input, &normalized_path);

        self.import_stack.pop();
        self.visiting.remove(&normalized_path);
        self.visited.insert(normalized_path);

        result
    }

    fn resolve_import_inner(
        &mut self,
        alias:           &str,
        input:           ImportInput<'_>,
        normalized_path: &str,
    ) -> bool {
        let mut local_imports = HashMap::new();
        // Read once, before the input is handed to the analysis at the end.
        let declared: Option<ImportsSection> = input.imports().cloned();

        // ── Step 1: Resolve all transitive dependencies FIRST ─────────────────
        if let Some(ref imports_section) = declared {
            let nested_base_dir = if Self::is_cloud_url(normalized_path) {
                Self::get_cloud_url_directory(normalized_path)
            } else {
                Path::new(normalized_path)
                    .parent()
                    .map(|p| p.to_string_lossy().to_string())
                    .unwrap_or_else(|| ".".to_string())
            };

            let nested_imports: Vec<ImportDeclaration> = imports_section.imports.clone();

            for nested_import in &nested_imports {
                let nested_path = if nested_import.is_cloud_import {
                    nested_import.path.clone()
                } else {
                    Self::resolve_path(&nested_base_dir, &nested_import.path)
                };

                if self.visited.contains(&nested_path) {
                    if let Some(existing_ns) =
                        self.symbol_table.try_get_namespace(&nested_import.alias)
                    {
                        local_imports.insert(
                            nested_import.alias.clone(),
                            existing_ns.clone(),
                        );
                        continue;
                    } else {
                        self.error_manager.add_imports_resolution_error(
                            ImportsResolutionErrorType::GeneralError,
                            format!(
                                "Internal: namespace '{}' marked visited but absent from symbol table",
                                nested_import.alias
                            ),
                            nested_import.alias.clone(),
                            Some(nested_import.path.clone()),
                            Some(nested_path.clone()),
                            None,
                            0, 0, None,
                        );
                        return false;
                    }
                }

                let normalized_nested = if Self::is_cloud_url(&nested_path) {
                    Self::strip_query_parameters(&nested_path)
                } else {
                    match std::fs::canonicalize(&nested_path) {
                        Ok(p)  => p.to_string_lossy().to_string(),
                        Err(_) => nested_path.clone(),
                    }
                };

                if self.visiting.contains(&normalized_nested) {
                    let cycle_path  = self.build_cycle_path(&normalized_nested);
                    let cycle_chain = self.build_cycle_chain_list(&normalized_nested);
                    self.error_manager.add_imports_resolution_error(
                        ImportsResolutionErrorType::CircularDependency,
                        format!("Circular dependency detected: {}", cycle_path),
                        nested_import.alias.clone(),
                        Some(nested_import.path.clone()),
                        Some(normalized_nested.clone()),
                        Some(cycle_chain),
                        0, 0, None,
                    );
                    return false;
                }

                let mut nested_raw =
                    match self.read_and_parse_raw(nested_import, &nested_path) {
                        Ok(a)  => a,
                        Err(_) => return false,
                    };

                let empty_tree = DixScript::new();
                if !self.resolve_import_recursive(
                    &nested_import.alias,
                    nested_raw.input(&empty_tree),
                    &nested_path,
                ) {
                    return false;
                }

                if let Some(ns) =
                    self.symbol_table.try_get_namespace(&nested_import.alias)
                {
                    local_imports.insert(nested_import.alias.clone(), ns.clone());
                }
            }
        }

        // ── Step 2: Seed namespaces for enhancement ───────────────────────────
        let seed_namespaces: HashMap<String, ImportedNamespace> =
            if let Some(ref imports_section) = declared {
                imports_section
                    .imports
                    .iter()
                    .filter_map(|imp| {
                        self.symbol_table
                            .namespaces
                            .get(&imp.alias)
                            .map(|ns| (imp.alias.clone(), ns.clone()))
                    })
                    .collect()
            } else {
                HashMap::new()
            };

        if self.debug_config.is_enabled {
            self.error_manager.log_debug_with(|| format!(
                "[ImportsResolver] Seeding '{}' enhancement with {} namespace(s): [{}]",
                alias,
                seed_namespaces.len(),
                seed_namespaces.keys().cloned().collect::<Vec<_>>().join(", ")
            ));
        }

        let enhanced =
            match self.analyze_and_enhance(input, normalized_path, alias, &seed_namespaces) {
                Ok(a)  => a,
                Err(_) => return false,
            };

        // ── Step 3: Extract symbols ───────────────────────────────────────────
        let functions =
            Self::extract_global_functions(enhanced.quick_functions.as_ref(), alias);
        let enums = Self::extract_enums(enhanced.enums.as_ref());

        if self.debug_config.is_enabled {
            if let Some(ref qf) = enhanced.quick_functions {
                let skipped = qf.functions.len().saturating_sub(functions.len());
                self.error_manager.log_debug_with(|| format!(
                    "[ImportsResolver] Extracted {}/{} functions from '{}' ({} scoped, not exported)",
                    functions.len(),
                    qf.functions.len(),
                    alias,
                    skipped
                ));
            }
        }

        self.symbol_table.register_namespace(
            alias.to_string(),
            normalized_path.to_string(),
            functions.clone(),
            enums.clone(),
            local_imports.clone(),
        );

        if self.debug_config.is_enabled {
            self.error_manager.log_debug_with(|| format!(
                "[ImportsResolver] Registered namespace '{}' with {} functions, {} enums, {} local imports",
                alias,
                functions.len(),
                enums.len(),
                local_imports.len()
            ));
        }

        true
    }

    // ── Phase 1: Read and parse raw AST (Approach B) ──────────────────────────
    //
    // Tokenizes the full content first, splits @CONFIG tokens, processes config
    // via process_config_tokens (accurate positions, no source stripping), then
    // passes rest_tokens to GeneralParser. This is identical to the main loader
    // pipeline and gives imported files the same Approach B benefits.

    fn read_and_parse_raw(
        &mut self,
        import:        &ImportDeclaration,
        resolved_path: &str,
    ) -> Result<ParsedImport, String> {
        let content = self.read_import_content(import, resolved_path)?;

        if let Some(ref verify_hash) = import.verify_hash {
            HashVerifier::verify_hash(&content, verify_hash, &import.alias, resolved_path)
                .map_err(|e| {
                    self.error_manager.add_imports_resolution_error(
                        ImportsResolutionErrorType::HashVerificationFailed,
                        e.message.clone(),
                        import.alias.clone(),
                        Some(import.path.clone()),
                        Some(resolved_path.to_string()),
                        None, 0, 0, None,
                    );
                    format!("Hash verification failed: {}", e)
                })?;

            if self.debug_config.is_enabled {
                self.error_manager.log_debug_with(|| format!(
                    "[ImportsResolver] Hash verification passed for '{}'",
                    import.alias
                ));
            }
        }

        if content.trim().is_empty() {
            self.error_manager.log_warning_with(|| format!(
                "[ImportsResolver] Imported file '{}' is empty",
                resolved_path
            ));
            return Ok(ParsedImport::Empty);
        }

        // ── Approach B: tokenize full content ─────────────────────────────────
        let mut import_settings = self.operational_settings.clone();
        import_settings.source_file_path = Some(resolved_path.to_string());
        // Safe defaults for the tokenizer pass — real settings come from config.
        let tokenizer_settings = OperationalSettings {
            error_handling_strategy: import_settings.error_handling_strategy,
            debug_mode:              DebugMode::Off,
            source_file_path:        Some(resolved_path.to_string()),
            ..OperationalSettings::default()
        };

        let tokenizer = Tokenizer::new_with_error_manager(
            &content,
            &tokenizer_settings,
            self.error_manager.clone(),
        );
        let compact = tokenizer.tokenize_compact();

        if compact.tokens.is_empty() {
            self.error_manager.add_imports_resolution_error(
                ImportsResolutionErrorType::ParseError,
                "Tokenization produced no tokens".to_string(),
                import.alias.clone(),
                Some(import.path.clone()),
                Some(resolved_path.to_string()),
                None, 0, 0, None,
            );
            return Err("Tokenization produced no tokens".to_string());
        }

        // ── Split @CONFIG from the rest ───────────────────────────────────────
        let split = split_config_compact(&compact);

        let config_result = {
            let mut handler = ConfigSectionHandler::new_with_error_manager(
                None,
                self.error_manager.clone(),
            );
            handler.process_config_tokens(&split.config_tokens)
        };

        // Update import settings with real operational settings from config.
        import_settings = config_result.operational_settings.clone();
        import_settings.source_file_path = Some(resolved_path.to_string());
        // Keep skip_imports_resolution from caller to prevent nested resolver
        // spinning up with no knowledge of the outer visiting set.
        import_settings.skip_imports_resolution =
            self.operational_settings.skip_imports_resolution;

        if self.debug_config.is_enabled {
            self.error_manager.log_debug_with(|| format!(
                "[ImportsResolver] Parsing imported file '{}'",
                import.alias
            ));
        }

        // ── Parse rest_tokens ─────────────────────────────────────────────────
        let general_parser = GeneralParser::new(
            Vec::new(),
            &config_result.config_section,
            &import_settings,
        )
        .map_err(|e| {
            self.error_manager.add_imports_resolution_error(
                ImportsResolutionErrorType::ParseError,
                format!("Failed to create parser: {}", e),
                import.alias.clone(),
                Some(import.path.clone()),
                Some(resolved_path.to_string()),
                None, 0, 0, None,
            );
            format!("Failed to create parser: {}", e)
        })?;

        let general_parser = general_parser.with_compact_tokens(&compact, &split);
        // The sections hold their own tokens now.
        drop((compact, split));
        let document = general_parser.parse_document().map_err(|e| {
            let parse_errors = self.error_manager.get_parse_errors();
            if let Some(first) = parse_errors.first() {
                self.error_manager.add_imports_resolution_error(
                    ImportsResolutionErrorType::ParseError,
                    format!("Parse errors in imported file: {}", first.message),
                    import.alias.clone(),
                    Some(import.path.clone()),
                    Some(resolved_path.to_string()),
                    None,
                    first.line as i32,
                    first.column as i32,
                    None,
                );
            }
            format!("Parse errors in imported file: {}", e)
        })?;

        // The parser was given the already-parsed ConfigSection (it does not parse @CONFIG
        // itself) and puts it in the document, so the document is complete as it is.
        Ok(ParsedImport::Document(document))
    }

    // ── Phase 2: Semantic analysis and AST enhancement ────────────────────────

    fn analyze_and_enhance(
        &mut self,
        input:           ImportInput<'_>,
        resolved_path:   &str,
        alias:           &str,
        seed_namespaces: &HashMap<String, ImportedNamespace>,
    ) -> Result<EnhancedImport, String> {
        // A document is analyzed and enhanced as it is; the analyzer then reads every section from
        // it and takes the owned tree only because its constructor does, so that is empty.
        let stand_in = DixScript::new();
        let (raw_ast, mut document): (&DixScript, Option<&mut Document>) = match input {
            ImportInput::Owned(ast)       => (ast, None),
            ImportInput::Parsed(document) => (&stand_in, Some(document)),
        };
        let mut import_settings = self.operational_settings.clone();
        import_settings.source_file_path        = Some(resolved_path.to_string());
        // CRITICAL: prevent a nested ImportsResolver from being created inside
        // GeneralSemanticAnalyzer, which has no knowledge of our visiting set.
        import_settings.skip_imports_resolution = true;

        if self.debug_config.is_enabled {
            self.error_manager.log_debug_with(|| format!(
                "[ImportsResolver] Running semantic analysis on '{}' with {} seeded namespace(s)",
                alias,
                seed_namespaces.len()
            ));
        }

        // With a document the analyzer and the enhancer read it; without one (a file the caller
        // parsed) they read the owned tree.
        let mut semantic_analyzer = GeneralSemanticAnalyzer::new_with_seed_namespaces(
            raw_ast,
            &import_settings,
            self.error_manager.clone(),
            seed_namespaces,
        );
        if let Some(document) = document.as_deref() {
            semantic_analyzer = semantic_analyzer.with_document(document);
        }
        let semantic_result = semantic_analyzer.analyze();

        if !semantic_result.is_success {
            let summary = semantic_result
                .errors
                .first()
                .map(|e| format!("{}: {}", e.error_type, e.message))
                .unwrap_or_else(|| "Unknown semantic error".to_string());

            self.error_manager.add_imports_resolution_error(
                ImportsResolutionErrorType::ParseError,
                format!(
                    "Semantic analysis failed for '{}': {} (total: {} errors)",
                    alias,
                    summary,
                    semantic_result.errors.len()
                ),
                alias.to_string(),
                Some(resolved_path.to_string()),
                Some(resolved_path.to_string()),
                None, 0, 0, None,
            );
            return Err(format!("Semantic analysis failed for '{}'", alias));
        }

        if self.debug_config.is_enabled {
            self.error_manager.log_debug_with(|| format!(
                "[ImportsResolver] Running AST enhancement on '{}'",
                alias
            ));
        }

        let mut ast_enhancer = GeneralAstEnhancer::new(&import_settings);
        let has_document = document.is_some();
        if let Some(document) = document.as_deref_mut() {
            ast_enhancer = ast_enhancer.with_document(document);
        }
        let enhancement_result = if has_document {
            ast_enhancer.enhance_document(Some(&semantic_result))
        } else {
            ast_enhancer.enhance(raw_ast, Some(&semantic_result))
        };

        if !enhancement_result.is_success {
            self.error_manager.add_imports_resolution_error(
                ImportsResolutionErrorType::ParseError,
                format!(
                    "AST enhancement failed for '{}': {} errors, {} warnings",
                    alias,
                    enhancement_result.errors.len(),
                    enhancement_result.warnings.len()
                ),
                alias.to_string(),
                Some(resolved_path.to_string()),
                Some(resolved_path.to_string()),
                None, 0, 0, None,
            );
            return Err(format!("AST enhancement failed for '{}'", alias));
        }

        // The namespace holds owned functions, so the enhanced section is exported, and only it:
        // the rest of the file is not copied.
        let enhanced = match document {
            Some(document) => EnhancedImport {
                quick_functions: document
                    .quick_functions
                    .as_ref()
                    .map(|section| section.export(&document.arena)),
                enums: document.enums.clone(),
            },
            None => EnhancedImport {
                quick_functions: enhancement_result.enhanced_ast.quick_functions,
                enums:           enhancement_result.enhanced_ast.enums,
            },
        };

        if self.debug_config.is_enabled {
            self.error_manager.log_debug_with(|| format!(
                "[ImportsResolver] Processed '{}' ({} functions)",
                alias,
                enhanced
                    .quick_functions
                    .as_ref()
                    .map(|qf| qf.functions.len())
                    .unwrap_or(0)
            ));
        }

        Ok(enhanced)
    }

    fn read_import_content(
        &mut self,
        import:        &ImportDeclaration,
        resolved_path: &str,
    ) -> Result<String, String> {
        if import.is_cloud_import {
            if self.debug_config.is_enabled {
                self.error_manager.log_debug_with(|| format!(
                    "[ImportsResolver] Downloading cloud import: {}",
                    import.path
                ));
            }
            self.download_cloud_file_sync(&import.path, &import.alias)
        } else {
            if self.debug_config.is_enabled {
                self.error_manager.log_debug_with(|| format!(
                    "[ImportsResolver] Reading local import: {}",
                    resolved_path
                ));
            }
            self.read_local_file_sync(resolved_path, import)
        }
    }

    /// Native variant: a real filesystem is available, so this is a
    /// straightforward read.
    #[cfg(not(target_arch = "wasm32"))]
    fn read_local_file_sync(
        &mut self,
        resolved_path: &str,
        import:        &ImportDeclaration,
    ) -> Result<String, String> {
        fs::read_to_string(resolved_path).map_err(|e| {
            self.error_manager.add_imports_resolution_error(
                ImportsResolutionErrorType::FileNotFound,
                format!("Failed to read file: {}", e),
                import.alias.clone(),
                Some(import.path.clone()),
                Some(resolved_path.to_string()),
                None, 0, 0, None,
            );
            format!("Failed to read file: {}", e)
        })
    }

    /// wasm32 variant: `std::fs` compiles here but every call always
    /// returns an error — there's no real filesystem on this target
    /// regardless of whether the host is a browser or Node.js, since
    /// `std::fs` doesn't special-case the host at compile time. Rather
    /// than surface whatever generic OS error `fs::read_to_string` would
    /// produce, this returns the same kind of clear, actionable message
    /// the cloud-import wasm32 path already gives: resolve the content on
    /// the JS side and hand it to `loadStr()` instead. Matches
    /// `download_cloud_file_sync`'s wasm32 variant in spirit and shape.
    #[cfg(target_arch = "wasm32")]
    fn read_local_file_sync(
        &mut self,
        resolved_path: &str,
        import:        &ImportDeclaration,
    ) -> Result<String, String> {
        let message = format!(
            "Local file imports are not supported when DixScript is compiled \
             to wasm32 — there is no real filesystem on this target. Read the \
             file yourself (e.g. JS fetch()/File API in a browser, or Node's \
             fs module) and either inline its content before calling loadStr(), \
             or pass it in directly instead of an @IMPORTS path. Path: {}",
            resolved_path
        );
        self.error_manager.add_imports_resolution_error(
            ImportsResolutionErrorType::FileNotFound,
            message.clone(),
            import.alias.clone(),
            Some(import.path.clone()),
            Some(resolved_path.to_string()),
            None, 0, 0, None,
        );
        Err(message)
    }

    #[cfg(all(not(target_arch = "wasm32"), feature = "cloud-import"))]
    fn download_cloud_file_sync(
        &mut self,
        cloud_url: &str,
        alias:     &str,
    ) -> Result<String, String> {
        let url_for_cache = Self::strip_query_parameters(cloud_url);

        if self.cloud_cache.is_cached(&url_for_cache) {
            if let Some(content) = self.cloud_cache.get_cached_content(&url_for_cache) {
                return Ok(content);
            }
            if self.debug_config.is_enabled {
                self.error_manager.log_debug(
                    "[ImportsResolver] Cache read failed, downloading fresh copy",
                );
            }
        }

        let provider =
            CloudProviderFactory::get_provider(cloud_url, &self.error_manager)
                .map_err(|e| {
                    self.error_manager.add_imports_resolution_error(
                        ImportsResolutionErrorType::CloudImportNotSupported,
                        e.clone(),
                        alias.to_string(),
                        Some(cloud_url.to_string()),
                        Some(cloud_url.to_string()),
                        None, 0, 0, None,
                    );
                    e
                })?;

        let content = tokio::runtime::Runtime::new()
            .map_err(|e| format!("Failed to create async runtime: {}", e))?
            .block_on(provider.download_file_async(cloud_url))
            .map_err(|e| {
                self.error_manager.add_imports_resolution_error(
                    ImportsResolutionErrorType::FileNotFound,
                    format!("Cloud download failed: {}", e),
                    alias.to_string(),
                    Some(cloud_url.to_string()),
                    Some(cloud_url.to_string()),
                    None, 0, 0, None,
                );
                format!("Cloud download failed: {}", e)
            })?;

        self.cloud_cache.cache_file(&url_for_cache, &content);
        Ok(content)
    }

    /// wasm32 variant: no tokio runtime can be constructed on this target
    /// (no real OS threads/scheduler for it to run on) and no HTTP
    /// provider exists either (see CloudProviderFactory's wasm32 variant)
    /// — so this returns the same kind of clear, actionable error
    /// `CloudProviderFactory::get_provider` would have, without ever
    /// touching tokio or reqwest at all. `cloud_cache`'s in-memory lookup
    /// is still consulted first for parity with the native path, even
    /// though nothing can ever populate it via a cloud download on this
    /// target — it costs nothing and keeps the two implementations
    /// structurally aligned.
    #[cfg(target_arch = "wasm32")]
    fn download_cloud_file_sync(
        &mut self,
        cloud_url: &str,
        alias:     &str,
    ) -> Result<String, String> {
        let url_for_cache = Self::strip_query_parameters(cloud_url);
        if self.cloud_cache.is_cached(&url_for_cache) {
            if let Some(content) = self.cloud_cache.get_cached_content(&url_for_cache) {
                return Ok(content);
            }
        }

        let message = format!(
            "Cloud (http/https) imports are not supported when DixScript is \
             compiled to wasm32 — fetch the content yourself (e.g. JS fetch() \
             in a browser, or Node's fs/http) and load it with loadStr() or \
             mergeSources() instead. URL: {}",
            cloud_url
        );
        self.error_manager.add_imports_resolution_error(
            ImportsResolutionErrorType::CloudImportNotSupported,
            message.clone(),
            alias.to_string(),
            Some(cloud_url.to_string()),
            Some(cloud_url.to_string()),
            None, 0, 0, None,
        );
        Err(message)
    }

    /// Native, but built without the `cloud-import` feature: the crate
    /// compiles fine (this whole function only exists in this cfg
    /// combination), but there's no `reqwest`/`tokio` in the dependency
    /// graph to actually download anything with. `cloud_cache` is still a
    /// plain data structure regardless of this feature (it's not gated by
    /// `cloud-import` at all), so a previously-cached entry — from a build
    /// that did have the feature on — still resolves here without error.
    #[cfg(all(not(target_arch = "wasm32"), not(feature = "cloud-import")))]
    fn download_cloud_file_sync(
        &mut self,
        cloud_url: &str,
        alias:     &str,
    ) -> Result<String, String> {
        let url_for_cache = Self::strip_query_parameters(cloud_url);
        if self.cloud_cache.is_cached(&url_for_cache) {
            if let Some(content) = self.cloud_cache.get_cached_content(&url_for_cache) {
                return Ok(content);
            }
        }

        let message = format!(
            "This file has a cloud (http/https) @IMPORTS reference, but this \
             build of dixscript was compiled without the 'cloud-import' \
             feature. Rebuild with `--features cloud-import` (or default \
             features) to resolve it. URL: {}",
            cloud_url
        );
        self.error_manager.add_imports_resolution_error(
            ImportsResolutionErrorType::CloudImportNotSupported,
            message.clone(),
            alias.to_string(),
            Some(cloud_url.to_string()),
            Some(cloud_url.to_string()),
            None, 0, 0, None,
        );
        Err(message)
    }

    // ── Symbol extraction ─────────────────────────────────────────────────────

    fn extract_global_functions(
        section:          Option<&QuickFuncsSection>,
        _namespace_name:  &str,
    ) -> HashMap<String, QuickFunctionInfo> {
        let mut functions = HashMap::new();

        let section = match section {
            Some(s) => s,
            None    => return functions,
        };

        for func in &section.functions {
            let is_global = match &func.scope_list {
                None => true,
                Some(scopes)
                    if scopes.len() == 1
                        && scopes[0].eq_ignore_ascii_case("global") => true,
                _ => false,
            };

            if !is_global { continue; }

            let parameters: Vec<ParameterInfo> = func
                .parameters
                .iter()
                .map(|p| ParameterInfo {
                    name:              p.name.clone(),
                    param_type:        p.data_type,
                    has_default_value: p.default_value.is_some(),
                    default_value:     p.default_value.clone(),
                })
                .collect();

            let signature = FunctionSignature {
                name:        func.name.clone(),
                return_type: func.return_type,
                parameters,
                scopes:      func.scope_list
                    .clone()
                    .unwrap_or_else(|| vec!["global".to_string()]),
                line:        func.position.line   as i32,
                column:      func.position.column as i32,
            };

            functions.insert(
                func.name.clone(),
                QuickFunctionInfo { signature, ast: func.clone() },
            );
        }

        functions
    }

    fn extract_enums(
        section: Option<&EnumsSection>,
    ) -> HashMap<String, HashMap<String, i32>> {
        let mut enums = HashMap::new();

        let section = match section {
            Some(s) => s,
            None    => return enums,
        };

        for enum_decl in &section.enums {
            let mut field_map   = HashMap::new();
            let mut auto_value  = 0i32;

            for field in &enum_decl.fields {
                if let Some(value) = field.value {
                    field_map.insert(field.name.clone(), value);
                    auto_value = value + 1;
                } else {
                    field_map.insert(field.name.clone(), auto_value);
                    auto_value += 1;
                }
            }

            enums.insert(enum_decl.name.clone(), field_map);
        }

        enums
    }

    // ── Utility helpers ───────────────────────────────────────────────────────

    #[inline]
    fn is_cloud_url(path: &str) -> bool {
        path.starts_with("http://") || path.starts_with("https://")
    }

    #[inline]
    fn strip_query_parameters(url: &str) -> String {
        match url.find('?') {
            Some(idx) => url[..idx].to_string(),
            None      => url.to_string(),
        }
    }

    fn get_cloud_url_directory(cloud_url: &str) -> String {
        let without_query = Self::strip_query_parameters(cloud_url);
        match without_query.rfind('/') {
            Some(idx) => without_query[..=idx].to_string(),
            None      => without_query,
        }
    }

    fn resolve_path(base_directory: &str, relative_path: &str) -> String {
        Path::new(base_directory)
            .join(relative_path)
            .to_string_lossy()
            .to_string()
    }

    fn extract_readable_path(path: &str) -> String {
        if Self::is_cloud_url(path) {
            path.split("://")
                .nth(1)
                .and_then(|s| s.split('/').next())
                .unwrap_or(path)
                .to_string()
        } else {
            Path::new(path)
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or(path)
                .to_string()
        }
    }

    fn build_cycle_path(&self, cycle_target: &str) -> String {
        let mut chain: Vec<String> = self
            .import_stack
            .iter()
            .map(|p| Self::extract_readable_path(p))
            .collect();
        chain.push(Self::extract_readable_path(cycle_target));
        chain.join(" -> ")
    }

    fn build_cycle_chain_list(&self, cycle_target: &str) -> Vec<String> {
        let mut chain: Vec<String> = self
            .import_stack
            .iter()
            .map(|p| Self::extract_readable_path(p))
            .collect();
        chain.push(Self::extract_readable_path(cycle_target));
        chain
    }

    pub fn get_statistics(&self) -> ImportResolutionStats {
        let total_functions: usize = self
            .symbol_table
            .namespaces
            .values()
            .map(|ns| ns.functions.len())
            .sum();

        let total_enums: usize = self
            .symbol_table
            .namespaces
            .values()
            .map(|ns| ns.enums.len())
            .sum();

        let total_local_imports: usize = self
            .symbol_table
            .namespaces
            .values()
            .map(|ns| ns.local_imports.len())
            .sum();

        ImportResolutionStats {
            total_namespaces:         self.symbol_table.namespaces.len(),
            total_functions_imported: total_functions,
            total_enums_imported:     total_enums,
            total_nested_imports:     total_local_imports,
            files_visited:            self.visited.len(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct ImportResolutionStats {
    pub total_namespaces:         usize,
    pub total_functions_imported: usize,
    pub total_enums_imported:     usize,
    pub total_nested_imports:     usize,
    pub files_visited:            usize,
}

impl std::fmt::Display for ImportResolutionStats {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "Namespaces: {}, Functions: {}, Enums: {}, Nested: {}, Files: {}",
            self.total_namespaces,
            self.total_functions_imported,
            self.total_enums_imported,
            self.total_nested_imports,
            self.files_visited
        )
    }
        }
