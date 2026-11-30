// ============================================================================
// NOTICE: Full documentation, design decisions, and fix history for this file
// live in docs/dixscript/compiler.md, section "Runtime/loader.rs"
// ============================================================================
use std::fs;
use std::path::Path;
use std::time::SystemTime;
use std::sync::Mutex;
use std::collections::HashMap;
use chrono::Utc;
use crate::Compiler::Core::Tokenizer::{Tokenizer, split_config_tokens};
use crate::Compiler::Core::Config::{ConfigSectionHandler, OperationalSettings};
#[cfg(feature = "dlm")]
use crate::Compiler::Core::Config::DebugMode;
use crate::Compiler::Core::{GeneralParser, GeneralSemanticAnalyzer, GeneralAstEnhancer};
#[cfg(feature = "dlm")]
use crate::Compiler::Core::BinarySerialization::{BinaryPacker, BinaryUnpacker};
use crate::Compiler::Core::ValueResolution::ValueResolver;
use crate::Compiler::Core::SectionAnalyzers::SchemaSectionAnalyzer;
#[cfg(feature = "dlm")]
use crate::Compiler::DLM::{DLMPipelineExecutor, DLMReverseExecutor, DLMPipelineResult};
#[cfg(feature = "dlm")]
use crate::Compiler::DLM::KeyManagement::KeyFileManager;
#[cfg(feature = "dlm-auditor")]
use crate::Compiler::DLM::Auditor::{IAuditor, DiyAuditor, EnhancedAuditor};
#[cfg(feature = "dlm")]
use crate::Compiler::Utilities::SecurityUtilities;
use crate::Compiler::AST::DixScript;
use crate::Compiler::AST::arena::{DocSecurity, Document};
#[cfg(feature = "dlm")]
use crate::Compiler::AST::DLMModuleType;
#[cfg(feature = "dlm-auditor")]
use crate::Compiler::AST::DLMModuleSubtype;
use crate::ErrorManager::{ErrorManager, RuntimeErrorType};
use super::load_options::DixLoadOptions;
#[cfg(feature = "dlm")]
use super::key_resolver::{KeyFileResolver, KeyFileResolution, KeyFileSource};
use super::dix_data::DixData;
use super::array_homogenizer::homogenize_document;

/// Internal loader for DixScript files.
///
/// Each `DixLoader` owns an isolated `ErrorManager` so loading multiple
/// files never mixes error state between calls. `load_cache` is likewise
/// per-instance for the same reason — see `DixLoadOptions.enable_caching`
/// and `load_text`'s use of it.
pub struct DixLoader {
    error_manager: ErrorManager,
    #[cfg(feature = "dlm")]
    key_resolver:  KeyFileResolver,
    // Keyed by file path -> (mtime at cache time, the loaded result).
    // Mutex because load_text takes &self, not &mut self (DixLoader is
    // typically held behind a shared reference — see hot_reload.rs, which
    // calls load_text repeatedly through one long-lived instance).
    load_cache: Mutex<HashMap<String, (SystemTime, DixData)>>,
}

/// Soft cap on distinct cached file paths before a full reset -- same
/// bounded-cache pattern used elsewhere in this codebase (MdixStringCache,
/// MdixRegex's compiled-pattern cache on the C# side). Realistically an
/// app loads a small, fixed set of distinct paths, so this is generous
/// headroom rather than an expected steady-state size.
const MAX_CACHED_FILES: usize = 256;

/// Bridges `DixLoadOptions.compatibility_mode`
/// (`Compiler::VersionControl::CompatibilityMode`: Strict/Tolerant/BestEffort)
/// to the type `OperationalSettings` actually holds
/// (`Compiler::AST::data_types::CompatibilityMode`: Strict/BestEffort/Permissive).
/// These are two distinct enums with overlapping names in different modules,
/// not the same type reused across the crate — Rust won't implicitly
/// coerce between them, and conflating them by name alone would be wrong.
/// Strict and BestEffort map across 1:1 by name; `Tolerant` ("warn but
/// continue", per its own doc comment) has no exact same-named counterpart
/// on the AST side, so it maps to `Permissive` as the closest available
/// match. Revisit this mapping if the two enums' intended distinctions
/// ever get reconciled into one type.
///
/// Separately worth knowing: as of this writing, `OperationalSettings.
/// compatibility_mode` itself is only ever read for `Debug`-formatting
/// into log lines (general_parser.rs, general_semantics_analyzer.rs) — it
/// doesn't yet gate any actual parsing/analysis behavior anywhere in the
/// compiler, regardless of how it's set (this was already true of the
/// `@CONFIG(compatibility_mode: ...)` source-level setting before this
/// change; this function only makes `DixLoadOptions.compatibility_mode`
/// as "live" as that already-decorative path, not more).
fn to_ast_compatibility_mode(
    mode: crate::Compiler::VersionControl::CompatibilityMode,
) -> crate::Compiler::AST::data_types::CompatibilityMode {
    use crate::Compiler::VersionControl::CompatibilityMode as LoadMode;
    use crate::Compiler::AST::data_types::CompatibilityMode as AstMode;
    match mode {
        LoadMode::Strict     => AstMode::Strict,
        LoadMode::BestEffort => AstMode::BestEffort,
        LoadMode::Tolerant   => AstMode::Permissive,
    }
}

impl DixLoader {
    pub fn new() -> Self {
        DixLoader {
            error_manager: ErrorManager::new_isolated(),
            #[cfg(feature = "dlm")]
            key_resolver:  KeyFileResolver::new(),
            load_cache: Mutex::new(HashMap::new()),
        }
    }

    /// Same as `new`, but suppresses all `eprintln!` log output (Info lines,
    /// per-error Lexer/Parser/AstEnhancement diagnostics, etc.) for every
    /// call made through this loader.
    ///
    /// Use this for fuzzing harnesses, benchmarks, or any other hot-loop
    /// caller invoking `load_from_str`/`load_text` at high frequency — the
    /// default loader logs unconditionally on every call (even with no
    /// `@CONFIG` debug settings in the source), and at fuzzing throughput
    /// that unbuffered stderr writing dominates wall-clock time and floods
    /// whatever is capturing output (a CI log, a terminal). Parsing behavior
    /// and returned `Result`s are identical either way — this only silences
    /// the logging side effect.
    pub fn new_silent() -> Self {
        DixLoader {
            error_manager: ErrorManager::new_isolated_silent(),
            #[cfg(feature = "dlm")]
            key_resolver:  KeyFileResolver::new(),
            load_cache: Mutex::new(HashMap::new()),
        }
    }

    // ── Public API ────────────────────────────────────────────────────────────

    pub fn load_text(
        &self,
        mdix_path: &str,
        options: &DixLoadOptions,
    ) -> Result<DixData, String> {
        self.error_manager.clear_errors();
        self.error_manager.log_info(&format!("Loading text file: {}", mdix_path));

        if !Path::new(mdix_path).exists() {
            let msg = format!("File not found: {}", mdix_path);
            self.error_manager.add_runtime_error(
                RuntimeErrorType::ResourceNotFound,
                msg.clone(),
                Some("DixLoader.load_text".to_string()),
                0, 0, vec![],
                Some("Check the file path".to_string()),
            );
            return Err(msg);
        }

        // enable_caching: "cache loaded data for hot-reload scenarios" (per
        // its own doc comment) -- if the file's mtime matches what it was
        // the last time *this* DixLoader instance loaded it, skip the
        // read+compile+DLM pipeline entirely and hand back a clone of the
        // cached result. A cache miss (new path, or mtime changed) just
        // falls through to the normal load below, so this can only ever
        // return stale-but-self-consistent data if the file changes inside
        // the narrow window between this mtime read and the read below --
        // and even then, the *next* call's mtime check would no longer
        // match and would correctly miss, not compound the staleness.
        let current_mtime = fs::metadata(mdix_path).ok().and_then(|m| m.modified().ok());

        if options.enable_caching {
            if let Some(mtime) = current_mtime {
                if let Ok(cache) = self.load_cache.lock() {
                    if let Some((cached_mtime, cached_data)) = cache.get(mdix_path) {
                        if *cached_mtime == mtime {
                            self.error_manager.log_info(
                                "Serving cached load (enable_caching, file unchanged)");
                            return Ok(cached_data.clone());
                        }
                    }
                }
            }
        }

        let source_bytes = fs::read(mdix_path).map_err(|e| {
            let msg = format!("Failed to read file {}: {}", mdix_path, e);
            self.error_manager.add_runtime_error(
                RuntimeErrorType::InvalidOperation,
                msg.clone(),
                Some("DixLoader.load_text".to_string()),
                0, 0, vec![], None,
            );
            msg
        })?;

        // The document is kept next to the tree exported from it: `DixData::from_ast` still reads
        // the tree, and a file with a compressor, an encryptor or an auditor packs and audits the
        // document instead of a copy of that tree.
        let document = self.compile_document_from_bytes(
            &source_bytes, mdix_path, to_ast_compatibility_mode(options.compatibility_mode),
        )?;
        let compiled_ast = document.export();

        // throw_on_missing_sections: "expected section" has no crate-wide
        // definition (every DixScript section is independently optional by
        // design), so this checks specifically for @DATA -- the one
        // section nearly every real .mdix file has, and whose total
        // absence is far more likely to mean "wrong/corrupt/truncated
        // file" than "intentionally data-free file". If that's not the
        // section you meant, this is the one place to adjust.
        if options.throw_on_missing_sections && compiled_ast.data.is_none() {
            let msg = format!("Expected @DATA section not found in '{}'", mdix_path);
            self.error_manager.add_runtime_error(
                RuntimeErrorType::ResourceNotFound,
                msg.clone(),
                Some("DixLoader.load_text".to_string()),
                0, 0, vec![],
                Some("Add an @DATA(...) section, or set \
                      throw_on_missing_sections = false".to_string()),
            );
            return Err(msg);
        }

        let file_gen = self.determine_dlm_behavior(compiled_ast, document, mdix_path, options)?;

        self.log_generated_files(&file_gen);
        self.error_manager.log_info("Text file loaded successfully");

        let data = DixData::from_ast(
            file_gen.resolved_ast,
            "1.0.0".to_string(),
            Utc::now(),
            file_gen.is_encrypted,
            file_gen.is_compressed,
            file_gen.applied_modules,
        );

        if options.enable_caching {
            if let Some(mtime) = current_mtime {
                if let Ok(mut cache) = self.load_cache.lock() {
                    if cache.len() >= MAX_CACHED_FILES { cache.clear(); }
                    cache.insert(mdix_path.to_string(), (mtime, data.clone()));
                }
            }
        }

        Ok(data)
    }

    pub fn load_from_str(
        &self,
        source: &str,
        options: &DixLoadOptions,
    ) -> Result<DixData, String> {
        self.error_manager.clear_errors();
        self.error_manager.log_info("Loading from string source");

        if source.trim().is_empty() {
            let msg = "Source string is empty".to_string();
            self.error_manager.add_runtime_error(
                RuntimeErrorType::InvalidArgument,
                msg.clone(),
                Some("DixLoader.load_from_str".to_string()),
                0, 0, vec![],
                Some("Provide non-empty DixScript source".to_string()),
            );
            return Err(msg);
        }

        let compiled_ast = self.compile_source(
            source, "<string_input>", to_ast_compatibility_mode(options.compatibility_mode),
        )?;

        if options.throw_on_missing_sections && compiled_ast.data.is_none() {
            let msg = "Expected @DATA section not found in source string".to_string();
            self.error_manager.add_runtime_error(
                RuntimeErrorType::ResourceNotFound,
                msg.clone(),
                Some("DixLoader.load_from_str".to_string()),
                0, 0, vec![],
                Some("Add an @DATA(...) section, or set \
                      throw_on_missing_sections = false".to_string()),
            );
            return Err(msg);
        }

        self.error_manager.log_info("String source loaded successfully");

        Ok(DixData::from_ast(
            compiled_ast,
            "1.0.0".to_string(),
            Utc::now(),
            false,
            false,
            vec![],
        ))
    }

    #[cfg(feature = "dlm")]
    /// Compile `source` and, if it declares an `@DLM(DCompressor...
    /// DEncryptor...)` section, run the DLM pipeline (compress, encrypt,
    /// audit) — entirely in memory, no filesystem access at all.
    ///
    /// `result.processed_data`/`result.key_file_content` are always
    /// populated in memory when DLM modules ran, regardless of platform.
    /// `result.encrypted_file_path`/`result.key_file_path` will be `None`
    /// on wasm32 (no real filesystem to write to there) — check
    /// `result.is_success`/`result.executed_modules`, not the path
    /// fields, to see what actually happened.
    ///
    /// If `source` has no `@DLM(...)` section (or one with no
    /// compressor/encryptor modules), `result.processed_data` is just the
    /// plain binary-packed AST with no compression/encryption applied,
    /// and `result.executed_modules` is empty — this mirrors exactly what
    /// `determine_dlm_behavior`'s own has_compressor/has_encryptor guard
    /// does for the file-based path, so a `source` with no DLM modules
    /// still round-trips correctly through
    /// `decompile_with_dlm_from_bytes` below (there's just nothing to
    /// decrypt/decompress on the way back either).
    pub fn compile_with_dlm_from_str(
        &self,
        source: &str,
        source_label: &str,
    ) -> Result<DLMPipelineResult, String> {
        let mut document = self.compile_document_from_bytes(
            source.as_bytes(),
            source_label,
            crate::Compiler::AST::data_types::CompatibilityMode::Strict,
        )?;

        // The security section is small, so it makes the round trip through its owned form that
        // `ensure_valid_security_section` works on; the rest of the document is not copied.
        let ensured_security = SecurityUtilities::ensure_valid_security_section(
            document.security.as_ref().map(|section| section.export(&document.arena)),
            document.dlm.as_ref(),
        );
        document.security = Some(DocSecurity::from_owned(&mut document.arena, &ensured_security));

        let mut packer = BinaryPacker::new();
        let ser_result  = packer.pack_document(&document);
        if !ser_result.is_success {
            return Err(format!("Binary serialization failed: {:?}", ser_result.errors));
        }

        let has_compressor_or_encryptor = document.dlm.as_ref()
            .map(|d| d.modules.iter().any(|m| {
                m.module_type == DLMModuleType::DCompressor
                    || m.module_type == DLMModuleType::DEncryptor
            }))
            .unwrap_or(false);

        if !has_compressor_or_encryptor {
            // Same guard determine_dlm_behavior applies for the file-based
            // path — no compressor/encryptor modules means nothing for
            // DLMPipelineExecutor to do, so don't call it at all; just
            // hand back the plain packed bytes as-is.
            let original_size = ser_result.binary_data.len();
            let mut result = DLMPipelineResult::new(original_size);
            result.is_success     = true;
            result.processed_data = ser_result.binary_data;
            result.processed_size = original_size;
            result.original_size  = original_size;
            return Ok(result);
        }

        let dlm_executor = DLMPipelineExecutor::new(source_label, "in-memory", DebugMode::Off);
        Ok(dlm_executor.execute_document(&mut document, ser_result.binary_data))
    }

    #[cfg(feature = "dlm")]
    /// Reverse of `compile_with_dlm_from_str`: takes the (possibly
    /// compressed+encrypted) bytes and the `.mdix.key` file content
    /// directly, entirely in memory, and returns the reconstructed
    /// `DixData`.
    ///
    /// `source_label` only feeds auditor/log labeling internally — it
    /// doesn't need to point at a real file, pass anything descriptive
    /// (e.g. `"in-memory"`).
    ///
    /// If `key_file_content` is empty, this assumes `data` is a plain
    /// binary-packed AST with no DLM applied (the mirror image of
    /// `compile_with_dlm_from_str`'s no-modules case) and unpacks it
    /// directly rather than attempting decryption.
    pub fn decompile_with_dlm_from_bytes(
        &self,
        data: Vec<u8>,
        key_file_content: &str,
        source_label: &str,
    ) -> Result<DixData, String> {
        let binary_data = if key_file_content.trim().is_empty() {
            data
        } else {
            let reverse_executor = DLMReverseExecutor::new(
                source_label,
                format!("{}.key", source_label),
                None,
                DebugMode::Off,
            );
            let reverse_result = reverse_executor.execute_from_bytes(data, key_file_content);
            if !reverse_result.is_success {
                return Err(format!("DLM reverse pipeline failed: {:?}", reverse_result.errors));
            }
            reverse_result.restored_data
        };

        let mut unpacker = BinaryUnpacker::new();
        let deser_result  = unpacker.unpack(&binary_data);
        if !deser_result.is_success {
            return Err(format!("Binary deserialization failed: {:?}", deser_result.errors));
        }
        let ast = deser_result.ast
            .ok_or_else(|| "Binary deserialization produced no AST".to_string())?;

        Ok(DixData::from_ast(
            ast,
            "1.0.0".to_string(),
            Utc::now(),
            false,
            false,
            vec![],
        ))
    }

    #[cfg(feature = "dlm")]
    pub fn load_encrypted(
        &self,
        enc_path: &str,
        options: &DixLoadOptions,
    ) -> Result<DixData, String> {
        self.error_manager.clear_errors();
        self.error_manager.log_info(&format!("Loading encrypted file: {}", enc_path));

        if !Path::new(enc_path).exists() {
            let msg = format!("Encrypted file not found: {}", enc_path);
            self.error_manager.add_runtime_error(
                RuntimeErrorType::ResourceNotFound,
                msg.clone(),
                Some("DixLoader.load_encrypted".to_string()),
                0, 0, vec![], None,
            );
            return Err(msg);
        }

        let encrypted_data = fs::read(enc_path).map_err(|e| {
            let msg = format!("Failed to read encrypted file {}: {}", enc_path, e);
            self.error_manager.add_runtime_error(
                RuntimeErrorType::InvalidOperation,
                msg.clone(),
                Some("DixLoader.load_encrypted".to_string()),
                0, 0, vec![], None,
            );
            msg
        })?;

        self.error_manager.log_info(&format!("Encrypted file size: {} bytes", encrypted_data.len()));

        let key_resolution = self.key_resolver.resolve_key_file(enc_path, options)?;
        self.error_manager.log_info(&format!("Key from: {}", key_resolution.source_description));

        self.decrypt_and_deserialize(&encrypted_data, &key_resolution, enc_path, options)
    }

    #[cfg(feature = "dlm")]
    pub fn load_from_encrypted_bytes(
        &self,
        encrypted_bytes: &[u8],
        key_file_content: &str,
        options: &DixLoadOptions,
    ) -> Result<DixData, String> {
        self.error_manager.clear_errors();
        self.error_manager.log_info(&format!(
            "Loading from encrypted bytes ({} bytes)", encrypted_bytes.len()
        ));

        if encrypted_bytes.is_empty() {
            let msg = "Encrypted bytes slice is empty".to_string();
            self.error_manager.add_runtime_error(
                RuntimeErrorType::InvalidArgument,
                msg.clone(),
                Some("DixLoader.load_from_encrypted_bytes".to_string()),
                0, 0, vec![],
                Some("Provide non-empty encrypted data".to_string()),
            );
            return Err(msg);
        }

        if key_file_content.trim().is_empty() {
            let msg = "Key file content string is empty".to_string();
            self.error_manager.add_runtime_error(
                RuntimeErrorType::InvalidArgument,
                msg.clone(),
                Some("DixLoader.load_from_encrypted_bytes".to_string()),
                0, 0, vec![],
                Some("Provide the full .mdix.key file content".to_string()),
            );
            return Err(msg);
        }

        let temp_dir  = std::env::temp_dir();
        let id        = crate::Utilities::Uuid::Uuid::new_v4();
        let temp_enc  = temp_dir.join(format!("dix_enc_{}.mdix.enc", id));
        let temp_key  = temp_dir.join(format!("dix_key_{}.mdix.key", id));

        fs::write(&temp_enc, encrypted_bytes)
            .map_err(|e| format!("Failed to write temp encrypted file: {}", e))?;
        fs::write(&temp_key, key_file_content)
            .map_err(|e| format!("Failed to write temp key file: {}", e))?;

        let key_resolution = KeyFileResolution {
            source: KeyFileSource::FilePath,
            source_description: "In-memory bytes provided by caller".to_string(),
            content: key_file_content.to_string(),
            file_path: Some(temp_key.clone()),
        };

        let result = self.decrypt_and_deserialize(
            encrypted_bytes,
            &key_resolution,
            temp_enc.to_str().unwrap_or(""),
            options,
        );

        for temp in [&temp_enc, &temp_key] {
            if let Err(e) = fs::remove_file(temp) {
                self.error_manager.log_warning(&format!(
                    "Failed to remove temp file '{}': {}", temp.display(), e
                ));
            }
        }

        result
    }

    // ── Compile-only path ─────────────────────────────────────────────────────
    //
    // Runs the full tokenise → parse → semantic → enhance → value-resolve
    // pipeline without running any DLM modules. Imports are resolved using the
    // file's own directory as the base path, so multi-file projects (like the
    // chemistry DB) resolve correctly.
    //
    // The pipeline's product is the arena `Document`. `compile_to_document*`
    // return it; `compile_to_resolved_ast*` are the owned-tree entry points for
    // callers that need a `DixScript`, and each is the document entry point plus
    // one export.

    /// Compiles the file at `file_path` and returns the resolved arena [`Document`].
    ///
    /// Imports are resolved from the file's own directory. The document is what
    /// [`compile_to_resolved_ast`](Self::compile_to_resolved_ast) exports: its
    /// `@QUICKFUNCS` section is the enhanced one, `@DATA` is resolved, its numeric
    /// arrays homogenized and its `@SCHEMA` (if any) validated against that data,
    /// and its `@ENUMS` section holds the imported enums the data referenced.
    ///
    /// # Errors
    ///
    /// Returns a message when the file does not exist or cannot be read, or when
    /// parsing, semantic analysis, value resolution or schema validation fails.
    pub fn compile_to_document(&self, file_path: &str) -> Result<Document, String> {
        self.document_from_path("compile_to_document", file_path)
    }

    /// String-based sibling of [`compile_to_document`](Self::compile_to_document): the same
    /// pipeline, minus the file read. `label` is used only for error messages (pass
    /// something like `"<source>"` or a caller-meaningful name); it is not a base path, so
    /// imports are not resolved through it.
    ///
    /// # Errors
    ///
    /// Returns a message when `source` is empty, or when parsing, semantic analysis, value
    /// resolution or schema validation fails.
    ///
    /// # Examples
    ///
    /// ```
    /// use dixscript::Runtime::DixLoader;
    ///
    /// let document = DixLoader::new_silent()
    ///     .compile_to_document_from_str("@DATA(\n  answer = 42\n)\n", "example")
    ///     .expect("the source compiles");
    /// assert!(document.data.is_some());
    /// assert!(document.export().data.is_some());
    /// ```
    pub fn compile_to_document_from_str(
        &self,
        source: &str,
        label: &str,
    ) -> Result<Document, String> {
        self.document_from_str("compile_to_document_from_str", source, label)
    }

    pub fn compile_to_resolved_ast(&self, file_path: &str) -> Result<DixScript, String> {
        self.document_from_path("compile_to_resolved_ast", file_path)
            .map(|document| document.export())
    }

    /// String-based sibling of `compile_to_resolved_ast` — same pipeline
    /// (tokenize -> parse -> semantic -> enhance -> value-resolve), minus
    /// the file read. `label` is used only for error messages (pass
    /// something like `"<source>"` or a caller-meaningful name) — it does
    /// not need to be a real path. Exists for targets with no real
    /// filesystem (wasm32-unknown-unknown has none at all) and for
    /// callers merging already-in-memory source text instead of files.
    pub fn compile_to_resolved_ast_from_str(
        &self,
        source: &str,
        label: &str,
    ) -> Result<DixScript, String> {
        self.document_from_str("compile_to_resolved_ast_from_str", source, label)
            .map(|document| document.export())
    }

    /// The file-reading half shared by the path entry points. `entry` is the public
    /// method's name, which the first log line carries.
    fn document_from_path(&self, entry: &str, file_path: &str) -> Result<Document, String> {
        self.error_manager.clear_errors();
        self.error_manager.log_info(&format!("{}: {}", entry, file_path));

        if !Path::new(file_path).exists() {
            return Err(format!("File not found: {}", file_path));
        }

        let source_bytes = fs::read(file_path)
            .map_err(|e| format!("Failed to read {}: {}", file_path, e))?;

        self.compile_document_from_bytes(
            &source_bytes, file_path, crate::Compiler::AST::data_types::CompatibilityMode::Strict,
        )
    }

    /// The empty-source check shared by the string entry points. `entry` is the public
    /// method's name, which the first log line carries.
    fn document_from_str(&self, entry: &str, source: &str, label: &str) -> Result<Document, String> {
        self.error_manager.clear_errors();
        self.error_manager.log_info(&format!("{}: {}", entry, label));

        if source.trim().is_empty() {
            return Err(format!("'{}': source is empty", label));
        }

        self.compile_document_from_bytes(
            source.as_bytes(), label, crate::Compiler::AST::data_types::CompatibilityMode::Strict,
        )
    }

    // ── Shared decryption + deserialization ───────────────────────────────────

    #[cfg(feature = "dlm")]
    fn decrypt_and_deserialize(
        &self,
        _encrypted_data: &[u8],
        key_resolution: &KeyFileResolution,
        enc_path: &str,
        options: &DixLoadOptions,
    ) -> Result<DixData, String> {
        let key_data = self.parse_key_file_content(&key_resolution.content)?;

        if key_data.is_password_mode && options.password.is_none() {
            let msg = "Password required for decryption. \
                       Rust API: use DixLoadOptions::with_password(). \
                       FFI callers: use mdix_load_encrypted_password() instead of mdix_load_encrypted().";
            self.error_manager.add_runtime_error(
                RuntimeErrorType::InvalidOperation,
                msg.to_string(),
                Some("DixLoader.decrypt_and_deserialize".to_string()),
                0, 0, vec![],
                Some("Provide the password used during compilation.".to_string()),
            );
            return Err(msg.to_string());
        }

        if key_data.is_password_mode {
            self.error_manager.log_info("Using password-based decryption");
        } else {
            self.error_manager.log_info("Using keyfile-based decryption");
        }

        let binary_data = self.execute_reverse_pipeline(enc_path, key_resolution, options)?;

        self.error_manager.log_info(&format!("Decrypted data size: {} bytes", binary_data.len()));

        let mut unpacker    = BinaryUnpacker::new();
        let deser_result    = unpacker.unpack(&binary_data);

        if !deser_result.is_success {
            let msg = format!("Binary deserialization failed: {:?}", deser_result.errors);
            self.error_manager.add_runtime_error(
                RuntimeErrorType::InvalidOperation,
                msg.clone(),
                Some("DixLoader.decrypt_and_deserialize".to_string()),
                0, 0, vec![], None,
            );
            return Err(msg);
        }

        let ast = deser_result
            .ast
            .ok_or_else(|| "Deserialization succeeded but AST is None".to_string())?;

        let is_encrypted  = key_data.applied_modules.iter().any(|m| m.contains("Encryptor"));
        let is_compressed = key_data.applied_modules.iter().any(|m| m.contains("Compressor"));

        self.error_manager.log_info("Encrypted data loaded successfully");

        Ok(DixData::from_ast(
            ast,
            key_data.version,
            key_data.compile_time,
            is_encrypted,
            is_compressed,
            key_data.applied_modules,
        ))
    }

    // ── Compilation pipeline (Approach B: tokenizer-first) ────────────────────

    /// Convenience wrapper for callers that already have text in memory
    /// (`load_from_str`, `compile_with_dlm_from_str`, and anywhere else that
    /// never touches the filesystem itself). `str::as_bytes()` is a free,
    /// zero-cost view — this changes nothing about how those callers work.
    fn compile_source(
        &self,
        source_text: &str,
        source_file_path: &str,
        compatibility_mode: crate::Compiler::AST::data_types::CompatibilityMode,
    ) -> Result<DixScript, String> {
        self.compile_source_from_bytes(source_text.as_bytes(), source_file_path, compatibility_mode)
    }

    /// Real compile pipeline. Takes `&[u8]` rather than `&str` specifically
    /// so a source file containing an `@RAW` `content -> {}` block with a
    /// genuinely non-UTF-8 payload can still be tokenized — only the spans
    /// that become identifier/string/etc. tokens get validated as UTF-8
    /// (inside the tokenizer), and `@RAW` payload bytes never do at all.
    /// The two actual file-reading call sites (`load_text`,
    /// `compile_to_resolved_ast`) call this directly via `fs::read`, not
    /// `fs::read_to_string`, for exactly this reason.
    ///
    /// Returns the owned tree: the document [`compile_document_from_bytes`] builds, exported.
    /// The callers that need a `DixScript` (the `DixData` and DLM paths) use this one.
    ///
    /// [`compile_document_from_bytes`]: Self::compile_document_from_bytes
    fn compile_source_from_bytes(
        &self,
        source_bytes: &[u8],
        source_file_path: &str,
        compatibility_mode: crate::Compiler::AST::data_types::CompatibilityMode,
    ) -> Result<DixScript, String> {
        self.compile_document_from_bytes(source_bytes, source_file_path, compatibility_mode)
            .map(|document| document.export())
    }

    /// The compile pipeline itself, ending in the arena [`Document`].
    ///
    /// Stages 1 to 6 build the document and enhance its `@QUICKFUNCS` section; stage 7 resolves
    /// its `@DATA` in place and merges the imported enums it referenced into its `enums`;
    /// stage 8 homogenizes the numeric arrays and stage 9 validates the `@SCHEMA`, both over
    /// the document's own arena. The enum registry lock is held until the document is returned.
    fn compile_document_from_bytes(
        &self,
        source_bytes: &[u8],
        source_file_path: &str,
        compatibility_mode: crate::Compiler::AST::data_types::CompatibilityMode,
    ) -> Result<Document, String> {
        // Stage 1: tokenize the full source with minimal initial settings.
        //
        // `new_with_error_manager` — same reasoning as every other stage in
        // this function: `new()` defaults to the process-wide shared
        // singleton instead of this loader's own scoped instance.
        let initial_settings = OperationalSettings {
            source_file_path: Some(source_file_path.to_string()),
            compatibility_mode,
            ..OperationalSettings::default()
        };

        let tokenizer  = Tokenizer::new_with_error_manager_from_bytes(
            source_bytes,
            &initial_settings,
            self.error_manager.clone(),
        );
        let tok_result = tokenizer.tokenize();

        // Stage 2: split @CONFIG tokens from the rest of the stream.
        let split = split_config_tokens(tok_result.tokens);

        // Stage 3: process @CONFIG to derive real operational settings.
        //
        // `new_with_error_manager(None, self.error_manager.clone())` — not
        // `new(None)`. The latter falls back to `ErrorManager::get_shared_instance()`,
        // a process-wide `OnceLock` singleton created once and reused for the
        // life of the process, completely bypassing this loader's own scoped
        // `self.error_manager` (including whether it was constructed via
        // `new_silent()`). Every `compile_source` call — i.e. every single
        // fuzz iteration, every hot-loop `load_from_str` call — was writing
        // into that same never-cleared singleton's internal error/log
        // collections, which only ever grow, never reset, for as long as the
        // process lives. Over a long-running fuzzing campaign (or any other
        // sustained hot-loop caller) that's an unbounded leak: cargo-fuzz
        // found exactly this via its `-rss_limit_mb` OOM detector, with an
        // allocation profile spread across millions of small, never-freed
        // chunks rather than one large one — the signature of a slow,
        // session-wide accumulation rather than a single malicious input.
        // `self.error_manager` is already a fresh, per-`DixLoader` instance
        // (dropped along with the loader, cleanly bounded), exactly like
        // `ImportsResolution/imports_resolver.rs` already does it correctly.
        let mut config_handler = ConfigSectionHandler::new_with_error_manager(
            None,
            self.error_manager.clone(),
        );
        let config_result      = config_handler.process_config_tokens(&split.config_tokens);

        let mut operational_settings = config_result.operational_settings;
        operational_settings.source_file_path = Some(source_file_path.to_string());
        self.error_manager.update_settings(operational_settings.clone());

        // Stage 4: parse the rest of the token stream.
        //
        // `new_for_lsp(..., self.error_manager.clone())` — not `new(...)`.
        // Same reasoning as the ConfigSectionHandler fix above: `new()` uses
        // the process-wide `ErrorManager::get_shared_instance()` singleton
        // and — per general_parser.rs's own doc comment — with
        // `propagate_error_manager = false` every section sub-parser
        // (Dlm/Security/Data/Imports/Enums/QuickFuncs) *also* independently
        // falls back to that same singleton rather than sharing one scoped
        // instance. `new_for_lsp` was already built for exactly this
        // "long-lived process, many parses, want isolated per-call error
        // state" scenario (that's what LSP needs too) — it sets
        // `propagate_error_manager = true`, which makes every sub-parser use
        // `self.error_manager.clone()` instead. `DixLoader` has the same
        // shape of requirement as the LSP here, just for fuzzing/embedding
        // rather than editor diagnostics, so it gets the same fix.
        let parser = GeneralParser::new_for_lsp(
            split.rest_tokens,
            &config_result.config_section,
            &operational_settings,
            self.error_manager.clone(),
        ).map_err(|e| format!("Parser init failed: {}", e.message()))?;

        // The parser returns a `Document` (one arena for every section), which stages 5 to 9
        // read and rewrite. No owned tree is built until a caller of an owned entry point
        // exports the result.
        let mut document = parser.parse_document()
            .map_err(|e| format!("Parse failed: {}", e.message()))?;

        // Acquire the enum-registry lock before touching anything that reads
        // or writes `enum_object::DIXSCRIPT_ENUMS`. Stage 5 (semantic
        // analysis, right below) is what populates it via
        // `register_enums_with_builtin_system`; Stage 7 (value resolution,
        // further down) is what actually calls `Enum.*` builtin methods that
        // read it back. Held through Stage 8 too rather than narrowed
        // further — that stage doesn't touch the registry and is fast, so
        // there's nothing to gain by releasing early, only more code paths
        // that could accidentally miss re-acquiring it later. See
        // `ENUM_REGISTRY_LOCK`'s own doc comment in `enum_object.rs` for why
        // this exists at all: without it, two `compile_source` calls running
        // concurrently on different threads can interleave their
        // register-then-consult windows and see "Enum 'X' not found" for an
        // enum that's declared just fine, just not there anymore by the time
        // it's needed.
        let _enum_registry_guard = crate::Builtins::Static::enum_object::ENUM_REGISTRY_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());

        // Stage 5: semantic analysis.
        //
        // `new_with_error_manager` — same reasoning as stages 3 and 4 above.
        // The analyzer takes an owned tree for the callers that have no document. With one attached
        // it reads every section from the document, so the owned tree is an empty stand-in and
        // the document is not exported.
        let owned_stand_in = DixScript::new();
        let semantic_analyzer = GeneralSemanticAnalyzer::new_with_error_manager(
            &owned_stand_in,
            &operational_settings,
            self.error_manager.clone(),
        )
        .with_document(&document);
        let semantic_result   = semantic_analyzer.analyze();

        if !semantic_result.is_success {
            let msgs: Vec<String> = semantic_result.errors.iter()
                .map(|e| e.message.clone())
                .collect();
            return Err(format!("Semantic analysis failed: {:?}", msgs));
        }

        // Stage 6: AST enhancement. The `@QUICKFUNCS` enhancer reads the document and writes the
        // enhanced section into its arena; only that section is copied out into the tree the
        // later stages read.
        self.error_manager.log_info("Running AST enhancement");
        let enhancer           = GeneralAstEnhancer::new_with_error_manager(
            &operational_settings,
            self.error_manager.clone(),
        )
        .with_document(&mut document);
        let enhancement_result = enhancer.enhance_document(Some(&semantic_result));

        // Stage 7's first phase (enum pre-resolution) reads the arena, so the document lives
        // until that stage is done.

        if !enhancement_result.is_success {
            self.error_manager.log_warning(&format!(
                "AST enhancement had {} issue(s) - continuing with best-effort result",
                enhancement_result.errors.len()
            ));
        } else {
            self.error_manager.log_info(&format!(
                "AST enhancement complete: {} enhancements applied",
                enhancement_result.total_enhancements
            ));
        }

        // Stage 7: value resolution (whenever there are functions, enums, or
        // data to resolve against).
        //
        // History: this gate used to be functions-only. A first attempt to
        // fix the "enums don't resolve with no QuickFuncs" bug expanded it to
        // include enum presence -- correct in spirit, but it exposed that
        // ValueResolver's Phase 1 (resolve_all_enum_values) collapsed every
        // Value::EnumValue into a bare Value::Integer, discarding
        // enum_name/field_name. That broke DixData::from_ast's independent
        // EnumValue-aware construction of DixValue::Enum for any file this
        // gate now touched -- confirmed against mdix-python's `enums_db`
        // fixture, whose TestEnumGetters suite depends on seeing an intact
        // EnumValue node.
        //
        // The actual fix was in Phase 1 itself (see resolve_enums_in_value's
        // Value::EnumValue arm, Compiler/Core/ValueResolution/enum_resolution.rs):
        // it now validates the enum+field reference but leaves the node
        // untouched at leaf/data positions (a bare `Enum.FIELD` sitting as a
        // field's value) -- only genuine computation contexts (QuickFunc call
        // arguments, arithmetic, conditionals), which route through the
        // entirely separate resolve_enums_in_expr / Expression::EnumAccess
        // path, still collapse to a concrete int, because those still
        // genuinely need one. With that fixed, running this stage no longer
        // destroys anything from_ast needs, so gating on enum presence here
        // is safe again -- and worth doing, since it's the only place with
        // symbol_table access to actually validate a namespace-qualified
        // (imported) enum reference; from_ast's own fallback has no
        // visibility into imported namespaces and would silently default an
        // unresolvable reference to 0 rather than erroring.
        let has_local_functions    = document.quick_functions.is_some();
        let has_imported_functions = semantic_result.symbol_table.as_ref()
            .map(|st| st.namespaces.values().any(|ns| !ns.functions.is_empty()))
            .unwrap_or(false);
        let has_local_enums    = document.enums.as_ref()
            .map(|e| !e.enums.is_empty())
            .unwrap_or(false);
        let has_imported_enums = semantic_result.symbol_table.as_ref()
            .map(|st| st.namespaces.values().any(|ns| !ns.enums.is_empty()))
            .unwrap_or(false);
        let has_data_section = document.data.is_some();

        if (has_local_functions || has_imported_functions || has_local_enums || has_imported_enums)
            && has_data_section
            && semantic_result.symbol_table.is_some()
        {
            self.error_manager.log_info("Starting value resolution");

            let value_resolver = ValueResolver::for_document(
                semantic_result.symbol_table.as_ref().unwrap(),
                operational_settings.debug_mode,
                self.error_manager.clone(),
                &mut document,
            );

            let resolution_result = value_resolver.resolve();

            if !resolution_result.is_success {
                let msgs: Vec<String> = resolution_result.errors.to_vec();
                return Err(format!("Value resolution failed: {:?}", msgs));
            }

            self.error_manager.log_info(&format!(
                "Value resolution complete: {} calls resolved",
                resolution_result.function_calls_resolved
            ));

            // The resolved data and the merged imported enums are in the document already;
            // product mode returns no owned tree.
        } else {
            self.error_manager.log_info(
                "Skipping value resolution (no functions, no enums, or no data)"
            );
        }

        // Stage 8: numeric array homogenization.
        //
        // QuickFunc-resolved array literals can end up with mixed numeric
        // element types (e.g. `[12.3, 4, 4.9]` where `4` stayed an Integer
        // because the original literal/expression was an int). This pass
        // promotes every element of a numeric array to the highest-precision
        // type present in that array, so the binary serializer, JSON/TOML
        // converters, and the LSP "Create Resolved" output all see a
        // consistent element type. Runs regardless of whether value
        // resolution happened. For text parsed from a source it only finds
        // arrays a function computed: semantic analysis rejects a literal
        // array of mixed numeric types before this stage is reached.
        homogenize_document(&mut document);

        // Stage 9: @SCHEMA validation against the fully resolved @DATA.
        //
        // The semantic phase (Stage 5) already checked every plain literal,
        // but it can't see values a QuickFunc computes — those were skipped
        // there. Now that value resolution has made them concrete, this is
        // the only place a schema can constrain them. A file whose literals
        // already failed never reaches this point, so nothing is reported
        // twice.
        if let Some(schema) = document.schema.as_ref() {
            let mut schema_analyzer = SchemaSectionAnalyzer::new_with_error_manager(
                &operational_settings,
                self.error_manager.clone(),
            );
            let schema_result = schema_analyzer.validate_resolved_doc(
                schema,
                document.data.as_ref(),
                &document.arena,
            );

            if !schema_result.is_success {
                let msgs: Vec<String> = schema_result.errors.iter()
                    .map(|e| e.message.clone())
                    .collect();
                return Err(format!("Schema validation failed: {:?}", msgs));
            }
        }

        Ok(document)
    }

    // ── DLM dispatch ──────────────────────────────────────────────────────────

    #[cfg(feature = "dlm")]
    fn determine_dlm_behavior(
        &self,
        ast: DixScript,
        mut document: Document,
        source_file_path: &str,
        options: &DixLoadOptions,
    ) -> Result<DLMFileGeneration, String> {
        // `ast` is the tree exported from `document`. It is moved into the result, which is what a
        // file without DLM modules returns; the paths that pack or audit use the document, and the
        // one that has to change a copy (the security section) changes the document, so the tree
        // is never copied.
        let mut result = DLMFileGeneration {
            resolved_ast:         ast,
            is_encrypted:         false,
            is_compressed:        false,
            applied_modules:      Vec::new(),
            generated_enc_file:   None,
            generated_key_file:   None,
            generated_audit_file: None,
        };

        let dlm_section = match result.resolved_ast.dlm.as_ref() {
            Some(d) if !d.modules.is_empty() => d,
            _ => {
                self.error_manager.log_info("No DLM modules - returning resolved AST only");
                return Ok(result);
            }
        };

        let has_auditor    = dlm_section.modules.iter().any(|m| m.module_type == DLMModuleType::DAuditor);
        let has_compressor = dlm_section.modules.iter().any(|m| m.module_type == DLMModuleType::DCompressor);
        let has_encryptor  = dlm_section.modules.iter().any(|m| m.module_type == DLMModuleType::DEncryptor);

        if has_auditor && !has_compressor && !has_encryptor {
            self.error_manager.log_info("DAuditor only - generating .mdix.au file");
            let audit_file = self.generate_audit_only(&document, source_file_path, options)?;
            result.applied_modules.push("DAuditor".to_string());
            result.generated_audit_file = Some(audit_file);
            return Ok(result);
        }

        if has_compressor || has_encryptor {
            self.error_manager.log_info("DCompressor/DEncryptor detected - generating binary files");

            let output_dir = options.output_directory.as_deref().unwrap_or_else(|| {
                Path::new(source_file_path)
                    .parent()
                    .and_then(|p| p.to_str())
                    .unwrap_or(".")
            });

            fs::create_dir_all(output_dir)
                .map_err(|e| format!("Failed to create output directory {}: {}", output_dir, e))?;

            let ensured_security = SecurityUtilities::ensure_valid_security_section(
                document.security.as_ref().map(|section| section.export(&document.arena)),
                document.dlm.as_ref(),
            );
            document.security = Some(DocSecurity::from_owned(&mut document.arena, &ensured_security));

            let mut packer     = BinaryPacker::new();
            let ser_result     = packer.pack_document(&document);

            if !ser_result.is_success {
                return Err(format!("Binary serialization failed: {:?}", ser_result.errors));
            }

            self.error_manager.log_info(&format!(
                "Binary serialization complete: {} bytes", ser_result.binary_data.len()
            ));

            let dlm_executor = DLMPipelineExecutor::new(source_file_path, output_dir, DebugMode::Off);
            let dlm_result   = dlm_executor.execute_document(&mut document, ser_result.binary_data);

            if !dlm_result.is_success {
                return Err(format!("DLM pipeline failed: {:?}", dlm_result.errors));
            }

            result.is_compressed        = has_compressor;
            result.is_encrypted         = has_encryptor;
            result.applied_modules      = dlm_result.executed_modules;
            result.generated_enc_file   = dlm_result.encrypted_file_path;
            result.generated_key_file   = dlm_result.key_file_path;
            result.generated_audit_file = dlm_result.audit_file_path;

            self.error_manager.log_info(&format!(
                "DLM pipeline complete: {} modules executed",
                result.applied_modules.len()
            ));
        }

        Ok(result)
    }

    /// Without the `dlm` feature nothing can execute DLM modules. A file with no
    /// `@DLM` modules loads exactly as before; one that declares any fails loudly
    /// instead of silently skipping the compression / encryption / audit it asked
    /// for.
    #[cfg(not(feature = "dlm"))]
    fn determine_dlm_behavior(
        &self,
        ast: DixScript,
        _document: Document,
        _source_file_path: &str,
        _options: &DixLoadOptions,
    ) -> Result<DLMFileGeneration, String> {
        match ast.dlm.as_ref() {
            Some(d) if !d.modules.is_empty() => {
                let msg = "This file declares @DLM modules (DCompressor / DEncryptor / DAuditor), \
                           but this build of dixscript was compiled without the 'dlm' feature, so \
                           they cannot run. Rebuild with default features (or `--features dlm`), or \
                           remove the @DLM section."
                    .to_string();
                self.error_manager.add_runtime_error(
                    RuntimeErrorType::InvalidArgument,
                    msg.clone(),
                    Some("DixLoader.determine_dlm_behavior".to_string()),
                    0, 0, vec![],
                    Some("Enable the 'dlm' cargo feature".to_string()),
                );
                Err(msg)
            }
            _ => {
                self.error_manager.log_info("No DLM modules - returning resolved AST only");
                Ok(DLMFileGeneration {
                    resolved_ast:         ast,
                    is_encrypted:         false,
                    is_compressed:        false,
                    applied_modules:      Vec::new(),
                    generated_enc_file:   None,
                    generated_key_file:   None,
                    generated_audit_file: None,
                })
            }
        }
    }

    #[cfg(all(feature = "dlm", feature = "dlm-auditor"))]
    fn generate_audit_only(
        &self,
        document: &Document,
        source_file_path: &str,
        options: &DixLoadOptions,
    ) -> Result<String, String> {
        let output_dir = options.output_directory.as_deref().unwrap_or_else(|| {
            Path::new(source_file_path)
                .parent()
                .and_then(|p| p.to_str())
                .unwrap_or(".")
        });

        fs::create_dir_all(output_dir)
            .map_err(|e| format!("Failed to create output directory {}: {}", output_dir, e))?;

        let dlm_section    = document.dlm.as_ref().unwrap();
        let auditor_module = dlm_section.modules.iter()
            .find(|m| m.module_type == DLMModuleType::DAuditor)
            .ok_or_else(|| "DAuditor module not found in DLM section".to_string())?;

        let mut auditor: Box<dyn IAuditor> = match auditor_module.subtype {
            Some(DLMModuleSubtype::Diy) | None => {
                Box::new(DiyAuditor::new(source_file_path, output_dir))
            }
            Some(DLMModuleSubtype::Enhanced) => Box::new(EnhancedAuditor::new_document(
                source_file_path.to_string(),
                output_dir.to_string(),
                document.clone(),
            )),
            Some(other) => return Err(format!("Unknown auditor subtype: {:?}", other)),
        };

        let audit_result = auditor
            .start_audit_document(document, &[])
            .map_err(|e| format!("Failed to start audit: {}", e))?;

        auditor.finalize_audit()
            .map_err(|e| format!("Failed to finalize audit: {}", e))?;

        self.error_manager.log_info(&format!("Audit file created: {}", audit_result.audit_file_path));
        Ok(audit_result.audit_file_path)
    }

    /// `dlm` is on but `dlm-auditor` is not: there is no auditor to run.
    #[cfg(all(feature = "dlm", not(feature = "dlm-auditor")))]
    fn generate_audit_only(
        &self,
        _document: &Document,
        _source_file_path: &str,
        _options: &DixLoadOptions,
    ) -> Result<String, String> {
        let msg = "This file declares a DAuditor module, but this build of dixscript was \
                   compiled without the 'dlm-auditor' feature. Rebuild with default features \
                   (or `--features dlm-auditor`), or remove the DAuditor module."
            .to_string();
        self.error_manager.add_runtime_error(
            RuntimeErrorType::InvalidArgument,
            msg.clone(),
            Some("DixLoader.generate_audit_only".to_string()),
            0, 0, vec![],
            Some("Enable the 'dlm-auditor' cargo feature".to_string()),
        );
        Err(msg)
    }

    // ── Key file parsing ──────────────────────────────────────────────────────

    #[cfg(feature = "dlm")]
    fn parse_key_file_content(&self, key_content: &str) -> Result<LoaderKeyMetadata, String> {
        let temp_dir      = std::env::temp_dir();
        let temp_key_file = temp_dir.join(format!(
            "temp_mdixkey_{}.mdix.key", crate::Utilities::Uuid::Uuid::new_v4()
        ));

        fs::write(&temp_key_file, key_content)
            .map_err(|e| format!("Failed to write temp key file: {}", e))?;

        let key_manager = KeyFileManager::new(
            String::new(),
            temp_dir.to_string_lossy().to_string(),
        );

        let km = key_manager
            .read_key_file(temp_key_file.to_str().unwrap_or(""))
            .map_err(|e| format!("Failed to parse key file content: {}", e))?;

        if let Err(e) = fs::remove_file(&temp_key_file) {
            self.error_manager.log_warning(&format!("Failed to clean up temp key file: {}", e));
        }

        let is_password_mode = km.key_data.encryption
            .as_ref()
            .map(|enc| enc.kdf.is_some())
            .unwrap_or(false);

        let mut applied_modules = Vec::new();
        if km.key_data.compression.is_some() {
            applied_modules.push("Compressor".to_string());
        }
        if km.key_data.encryption.is_some() {
            applied_modules.push("Encryptor".to_string());
        }
        if km.pipeline.modules_used.iter().any(|m| m.to_lowercase().contains("dauditor")) {
            applied_modules.push("Auditor".to_string());
        }

        Ok(LoaderKeyMetadata {
            version:          km.config.version,
            compile_time:     Utc::now(),
            applied_modules,
            is_password_mode,
        })
    }

    // ── Reverse pipeline ──────────────────────────────────────────────────────

    #[cfg(feature = "dlm")]
    fn execute_reverse_pipeline(
        &self,
        enc_path: &str,
        resolved_key: &KeyFileResolution,
        options: &DixLoadOptions,
    ) -> Result<Vec<u8>, String> {
        let (key_file_path, using_temp) = match &resolved_key.source {
            KeyFileSource::FilePath | KeyFileSource::AutoDetected => {
                let path = resolved_key.file_path.as_ref()
                    .ok_or_else(|| "FilePath/AutoDetected source missing file_path".to_string())?;
                (path.to_string_lossy().to_string(), false)
            }
            KeyFileSource::DirectContent | KeyFileSource::Url => {
                let temp_dir      = std::env::temp_dir();
                let temp_key_path = temp_dir.join(format!(
                    "temp_key_{}.mdix.key", crate::Utilities::Uuid::Uuid::new_v4()
                ));
                fs::write(&temp_key_path, &resolved_key.content)
                    .map_err(|e| format!("Failed to write temp key file: {}", e))?;
                self.error_manager.log_info(&format!(
                    "Created temporary key file: {}", temp_key_path.display()
                ));
                (temp_key_path.to_string_lossy().to_string(), true)
            }
        };

        let reverse_executor = DLMReverseExecutor::new(
            enc_path,
            &key_file_path,
            options.password.clone(),
            DebugMode::Off,
        );

        let reverse_result = reverse_executor.execute();

        if using_temp {
            if let Err(e) = fs::remove_file(&key_file_path) {
                self.error_manager.log_warning(&format!(
                    "Failed to delete temp key file '{}': {}", key_file_path, e
                ));
            } else {
                self.error_manager.log_info("Temporary key file cleaned up");
            }
        }

        if !reverse_result.is_success {
            return Err(format!("Reverse pipeline failed: {:?}", reverse_result.errors));
        }

        Ok(reverse_result.restored_data)
    }

    // ── Utility ───────────────────────────────────────────────────────────────

    fn log_generated_files(&self, file_gen: &DLMFileGeneration) {
        if let Some(ref path) = file_gen.generated_enc_file {
            self.error_manager.log_info(&format!("Generated encrypted file: {}", path));
        }
        if let Some(ref path) = file_gen.generated_key_file {
            self.error_manager.log_info(&format!("Generated key file: {}", path));
        }
        if let Some(ref path) = file_gen.generated_audit_file {
            self.error_manager.log_info(&format!("Generated audit file: {}", path));
        }
    }
}

impl Default for DixLoader {
    fn default() -> Self {
        Self::new()
    }
}

// ── Internal result types ─────────────────────────────────────────────────────

struct DLMFileGeneration {
    resolved_ast:         DixScript,
    is_encrypted:         bool,
    is_compressed:        bool,
    applied_modules:      Vec<String>,
    generated_enc_file:   Option<String>,
    generated_key_file:   Option<String>,
    generated_audit_file: Option<String>,
}

#[cfg(feature = "dlm")]
struct LoaderKeyMetadata {
    version:          String,
    compile_time:     chrono::DateTime<Utc>,
    applied_modules:  Vec<String>,
    is_password_mode: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_loader_creation() {
        let loader = DixLoader::new();
        assert!(!loader.error_manager.has_errors());
    }

    #[test]
    fn test_load_from_str_empty_fails() {
        let loader = DixLoader::new();
        let result = loader.load_from_str("", &DixLoadOptions::new());
        assert!(result.is_err());
    }

    #[cfg(feature = "dlm")]
    #[test]
    fn test_load_from_encrypted_bytes_empty_fails() {
        let loader = DixLoader::new();
        let result = loader.load_from_encrypted_bytes(
            &[], "some_key_content", &DixLoadOptions::new()
        );
        assert!(result.is_err());
    }

    #[test]
    fn test_sequential_loads_dont_accumulate_errors() {
        let loader = DixLoader::new();
        let _ = loader.load_text("nonexistent_a.mdix", &DixLoadOptions::new());
        let _ = loader.load_text("nonexistent_b.mdix", &DixLoadOptions::new());
        let errors = loader.error_manager.get_runtime_errors();
        assert_eq!(errors.len(), 1, "only the most recent load's error should remain");
    }

    // ── DLM feature gating ────────────────────────────────────────────────
    // `@DLM(...)` always parses; what the features decide is whether a module
    // can RUN. Asking for one that is not compiled in must be a clear error,
    // never a silent skip. Each test below exists only in the configuration it
    // describes, so each runs under the matching `--no-default-features
    // --features ...` build.

    /// Writes `source` to a fresh temp directory and loads it with the output
    /// directory pointed there too, returning the loader's `Err` text (or
    /// panicking if the load succeeded).
    #[allow(dead_code)]
    fn load_text_err(tag: &str, source: &str) -> String {
        let dir = std::env::temp_dir().join(format!("dixscript_gate_{}_{}", tag, std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("gate_test.mdix");
        std::fs::write(&path, source).unwrap();
        let mut options = DixLoadOptions::new();
        options.output_directory = Some(dir.to_string_lossy().to_string());
        let result = DixLoader::new().load_text(path.to_str().unwrap(), &options);
        let _ = std::fs::remove_dir_all(&dir);
        match result {
            Err(e) => e,
            Ok(_) => panic!("expected load_text to fail for {tag}, but it succeeded"),
        }
    }

    #[test]
    fn plain_file_loads_in_every_configuration() {
        let dir = std::env::temp_dir().join(format!("dixscript_gate_plain_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("plain.mdix");
        std::fs::write(&path, "@DATA(\n name = \"v\"\n)\n").unwrap();
        let result = DixLoader::new().load_text(path.to_str().unwrap(), &DixLoadOptions::new());
        let _ = std::fs::remove_dir_all(&dir);
        assert!(result.is_ok(), "a file with no @DLM section must load without any DLM feature: {:?}", result.err());
    }

    #[cfg(not(feature = "dlm"))]
    #[test]
    fn dlm_section_is_a_clear_error_without_the_dlm_feature() {
        let e = load_text_err("nodlm", "@DLM(\n  DCompressor.gzip\n)\n@DATA(\n name = \"v\"\n)\n");
        assert!(e.contains("'dlm' feature"), "unhelpful error: {e}");
    }

    #[cfg(all(feature = "dlm", not(feature = "dlm-auditor")))]
    #[test]
    fn auditor_is_a_clear_error_without_dlm_auditor() {
        let e = load_text_err("noaud", "@DLM(\n  DAuditor.diy\n)\n@DATA(\n name = \"v\"\n)\n");
        assert!(e.contains("'dlm-auditor' feature"), "unhelpful error: {e}");
    }

    #[cfg(all(feature = "dlm", not(feature = "dlm-compressor")))]
    #[test]
    fn compressor_is_a_clear_error_without_dlm_compressor() {
        let e = load_text_err("nocomp", "@DLM(\n  DCompressor.gzip\n)\n@DATA(\n name = \"v\"\n)\n");
        assert!(e.contains("'dlm-compressor' feature"), "unhelpful error: {e}");
    }

    #[cfg(all(feature = "dlm", not(feature = "dlm-encryptor")))]
    #[test]
    fn encryptor_is_a_clear_error_without_dlm_encryptor() {
        let e = load_text_err("noenc", "@DLM(\n  DEncryptor.xor\n)\n@DATA(\n name = \"v\"\n)\n");
        assert!(e.contains("'dlm-encryptor' feature"), "unhelpful error: {e}");
    }

    #[cfg(all(feature = "dlm-encryptor", not(feature = "aes128-support")))]
    #[test]
    fn aes128_is_a_clear_error_without_aes128_support() {
        let e = load_text_err("noaes128", "@DLM(\n  DEncryptor.aes128\n)\n@DATA(\n name = \"v\"\n)\n");
        assert!(e.contains("'aes128-support' feature"), "unhelpful error: {e}");
    }

    #[cfg(all(feature = "dlm-encryptor", not(feature = "aes256-support")))]
    #[test]
    fn aes256_is_a_clear_error_without_aes256_support() {
        let e = load_text_err("noaes256", "@DLM(\n  DEncryptor.aes256\n)\n@DATA(\n name = \"v\"\n)\n");
        assert!(e.contains("'aes256-support' feature"), "unhelpful error: {e}");
    }

    #[cfg(all(feature = "dlm-encryptor", not(feature = "chacha20-support")))]
    #[test]
    fn chacha20_is_a_clear_error_without_chacha20_support() {
        let e = load_text_err("nochacha20", "@DLM(\n  DEncryptor.chacha20\n)\n@DATA(\n name = \"v\"\n)\n");
        assert!(e.contains("'chacha20-support' feature"), "unhelpful error: {e}");
    }
}
