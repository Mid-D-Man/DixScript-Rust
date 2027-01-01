// ============================================================================
// NOTICE: Full documentation, design decisions, and fix history for this file
// live in docs/dixscript/compiler.md, section "Compiler/Core/general_parser.rs"
// ============================================================================
//! GeneralParser — filters comments, extracts sections, delegates to section parsers.
//!
//! ## Error manager propagation
//! `propagate_error_manager = true` (LSP / `new_for_lsp`):
//!   every section parser gets `self.error_manager.clone()` so diagnostics from
//!   all sub-parsers aggregate in the same isolated per-document store.
//! `propagate_error_manager = false` (CLI / `new`):
//!   section parsers call their own `new()` and use the shared process singleton.
//!   Behaviour is functionally identical to the propagating path because the
//!   top-level error manager IS the shared singleton when constructed via `new()`.
//!
//! ## Arenas
//! The `@DATA`, `@QUICKFUNCS`, `@SECURITY`, `@RAW` and `@SCHEMA` parsers each build into an arena
//! of their own, because the sections can be parsed in parallel.
//! [`GeneralParser::parse_document`] appends those arenas, in source order, to the arena of one
//! [`Document`] and moves each section with it, so the result does not depend on which thread
//! finished first. [`GeneralParser::parse`] is `parse_document` followed by one export to the
//! owned AST, for the stages that still read it.

use crate::Compiler::AST::*;
use crate::Compiler::AST::arena::{
    Arena, ArenaOffsets, DocData, DocQuickFuncs, DocRawBlock, DocSchema, DocSecurity, Document,
};
use crate::Compiler::Core::Tokenizer::{CompactSection, Kind, Token, TokenType};
use crate::Compiler::Core::Tokenizer::token::SectionId;
use crate::Compiler::Core::Tokenizer::compact::{CompactTokens, Shape};
use crate::Compiler::Core::Tokenizer::config_token_splitter::CompactConfigSplit;
use crate::Compiler::Core::SectionParsers::*;
use crate::Compiler::Core::{OperationalSettings, ErrorHandlingStrategy};
use crate::Compiler::VersionControl::VersionConstraints;
use crate::Compiler::Utilities::{SecurityUtilities, CommentFilter};
use crate::ErrorManager::{ErrorManager, ParseException, DebugConfig};
use std::borrow::Cow;
use web_time::Instant;

#[cfg(not(target_arch = "wasm32"))]
const CONCURRENT_PARSING_ENABLED: bool = true;
#[cfg(target_arch = "wasm32")]
const CONCURRENT_PARSING_ENABLED: bool = false;

#[derive(Debug)]
struct SectionData<'c> {
    name:     String,
    tokens:   SectionTokens<'c>,
    position: usize,
}

/// A section's tokens: built ones from the full path, or a view of the compact stream.
enum SectionTokens<'c> {
    Full(Vec<Token>),
    Compact(CompactSection<'c>),
}

impl SectionTokens<'_> {
    /// Full tokens, for a parser that does not read compact ones yet.
    fn full(&self) -> Cow<'_, [Token]> {
        match self {
            SectionTokens::Full(tokens) => Cow::Borrowed(tokens),
            SectionTokens::Compact(view) => Cow::Owned(view.to_tokens()),
        }
    }
}

impl std::fmt::Debug for SectionTokens<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.full().fmt(f)
    }
}

#[derive(Debug, Clone, Default)]
pub struct ParseTimings {
    pub comment_filter_ms:  f64,
    pub section_extract_ms: f64,
    pub section_parse_ms:   f64,
    pub total_ms:           f64,
}

enum ParsedSection {
    DLM(Option<DLMSection>),
    Enums(Option<EnumsSection>),
    Imports(Option<ImportsSection>),
    /// The sections that hold values name nodes in the arena the parse was given.
    QuickFuncs(Option<DocQuickFuncs>),
    Data(Option<DocData>),
    Security(Option<DocSecurity>),
    /// Not a singleton like every other variant: one `parse_section_inner` call handles exactly
    /// one `@RAW(...)` occurrence, and `assign_section_to_document` appends it to `raw` rather
    /// than overwriting, so multiple `@RAW` blocks in one file each land correctly instead of the
    /// last one clobbering the others.
    Raw(Option<DocRawBlock>),
    /// `@SCHEMA` is a singleton, so a plain overwrite in `assign_section_to_document` is right.
    Schema(Option<DocSchema>),
}

impl ParsedSection {
    /// Moves the ids of a section whose arena has been appended to another one.
    fn shifted(self, offsets: ArenaOffsets) -> Self {
        match self {
            ParsedSection::DLM(section) => ParsedSection::DLM(section),
            ParsedSection::Enums(section) => ParsedSection::Enums(section),
            ParsedSection::Imports(section) => ParsedSection::Imports(section),
            ParsedSection::QuickFuncs(section) => {
                ParsedSection::QuickFuncs(section.map(|s| s.shifted(offsets)))
            }
            ParsedSection::Data(section) => ParsedSection::Data(section.map(|s| s.shifted(offsets))),
            ParsedSection::Security(section) => {
                ParsedSection::Security(section.map(|s| s.shifted(offsets)))
            }
            ParsedSection::Raw(block) => ParsedSection::Raw(block.map(|b| b.shifted(offsets))),
            ParsedSection::Schema(section) => {
                ParsedSection::Schema(section.map(|s| s.shifted(offsets)))
            }
        }
    }
}

pub struct GeneralParser<'a> {
    tokens:               Vec<Token>,
    config_section:       &'a ConfigSection,
    operational_settings: &'a OperationalSettings,
    debug_config:         DebugConfig,
    error_manager:        ErrorManager,
    position:             usize,
    allow_concurrent:     bool,
    has_imports_enabled:    bool,
    has_enums_enabled:      bool,
    has_dlm_enabled:        bool,
    has_quickfuncs_enabled: bool,
    has_raw_enabled:        bool,
    has_schema_enabled:     bool,
    is_advanced_mode:       bool,
    /// See module-level doc comment.
    propagate_error_manager: bool,
}

impl<'a> GeneralParser<'a> {
    // ── Constructors ──────────────────────────────────────────────────────────

    /// Full constructor used by both public paths.
    pub fn new_with_error_manager(
        tokens:               Vec<Token>,
        config_section:       &'a ConfigSection,
        operational_settings: &'a OperationalSettings,
        error_manager:        ErrorManager,
        allow_concurrent:     bool,
    ) -> Result<Self, ParseException> {
        Self::build(tokens, config_section, operational_settings, error_manager, allow_concurrent, true)
    }

    /// CLI path — sub-parsers use shared singleton via their own `new()`.
    pub fn new(
        tokens:               Vec<Token>,
        config_section:       &'a ConfigSection,
        operational_settings: &'a OperationalSettings,
    ) -> Result<Self, ParseException> {
        Self::build(
            tokens,
            config_section,
            operational_settings,
            ErrorManager::get_shared_instance(),
            true,
            false, // CLI: sub-parsers use new() directly
        )
    }

    /// LSP path — disables rayon + propagates the document's isolated error manager.
    pub fn new_for_lsp(
        tokens:               Vec<Token>,
        config_section:       &'a ConfigSection,
        operational_settings: &'a OperationalSettings,
        error_manager:        ErrorManager,
    ) -> Result<Self, ParseException> {
        Self::build(
            tokens,
            config_section,
            operational_settings,
            error_manager,
            false, // no rayon in LSP
            true,  // propagate isolated EM to sub-parsers
        )
    }

    fn build(
        tokens:                  Vec<Token>,
        config_section:          &'a ConfigSection,
        operational_settings:    &'a OperationalSettings,
        error_manager:           ErrorManager,
        allow_concurrent:        bool,
        propagate_error_manager: bool,
    ) -> Result<Self, ParseException> {
        let debug_config = DebugConfig::from_debug_mode(operational_settings.debug_mode);

        if debug_config.is_enabled {
            error_manager.log_info("Initializing GeneralParser v1.0.0");
            error_manager.log_info_with(|| format!(
                "Error strategy: {:?} | Compat: {:?} | Debug: {:?} | Concurrent: {} | Propagate EM: {}",
                operational_settings.error_handling_strategy,
                operational_settings.compatibility_mode,
                operational_settings.debug_mode,
                allow_concurrent,
                propagate_error_manager,
            ));
        }

        let is_advanced_mode       = operational_settings.is_advanced_mode();
        let has_quickfuncs_enabled = operational_settings.is_feature_enabled("quickfuncs");
        let has_enums_enabled      = operational_settings.is_feature_enabled("enums");
        let has_dlm_enabled        = operational_settings.is_feature_enabled("dlm");
        let has_imports_enabled    = operational_settings.is_feature_enabled("imports");
        let has_raw_enabled        = operational_settings.is_feature_enabled("raw");
        let has_schema_enabled     = operational_settings.is_feature_enabled("schema");

        let t_filter  = Instant::now();
        let filtered  = CommentFilter::filter(tokens)?;
        let filter_ms = t_filter.elapsed().as_secs_f64() * 1000.0;

        if debug_config.is_enabled {
            error_manager.log_debug_with(|| format!(
                "[GeneralParser] comment-filter: {:.3} ms — {} tokens remaining",
                filter_ms,
                filtered.len(),
            ));
        }

        Ok(GeneralParser {
            tokens: filtered,
            config_section,
            operational_settings,
            debug_config,
            error_manager,
            position: 0,
            allow_concurrent,
            has_imports_enabled,
            has_enums_enabled,
            has_dlm_enabled,
            has_quickfuncs_enabled,
            has_raw_enabled,
            has_schema_enabled,
            is_advanced_mode,
            propagate_error_manager,
        })
    }

    // ── Main parse ────────────────────────────────────────────────────────────

    /// Parses the file and returns the owned AST.
    ///
    /// This is [`parse_document`](Self::parse_document) followed by one export, for the stages
    /// that still read the owned types.
    pub fn parse(self) -> Result<DixScript, ParseException> {
        Ok(self.parse_document()?.export())
    }

    /// Parses the file and returns it as a [`Document`]: one arena that holds every value,
    /// expression and statement, and the sections that point into it.
    ///
    /// Sections parsed one after another build straight into the document's arena. Sections
    /// parsed in parallel each build into an arena of their own; those arenas are appended to
    /// the document's arena in source order, whichever thread finished first, and each section is
    /// moved with its arena. Either way the result is the same on every run.
    pub fn parse_document(self) -> Result<Document, ParseException> {
        let token_count = self.tokens.len();
        self.parse_with(token_count, Self::extract_all_sections)
    }

    /// [`parse_document`](Self::parse_document) over compact tokens. The sections are views of
    /// `compact`, so a parser that reads compact tokens builds no `Token`. Build the parser with
    /// no tokens first.
    pub(crate) fn parse_compact_document(
        self,
        compact: &CompactTokens<'_>,
        split: &CompactConfigSplit,
    ) -> Result<Document, ParseException> {
        let (rest, token_count, added_eof) = compact_rest(split);
        self.parse_with(token_count, |_| extract_compact(compact, split, &rest, added_eof))
    }

    fn parse_with<'c>(
        mut self,
        token_count: usize,
        extract: impl FnOnce(&mut Self) -> Result<Vec<SectionData<'c>>, ParseException>,
    ) -> Result<Document, ParseException> {
        let t_total = Instant::now();

        if self.debug_config.is_enabled {
            self.error_manager.log_info_with(|| format!(
                "Starting parse with {} tokens", token_count
            ));
        }

        self.validate_version_compatibility()?;

        let mut script = Document::new();
        // Config section was pre-parsed by ConfigSectionHandler; populate directly.
        script.config = Some(self.config_section.clone());

        if token_count <= 1 {
            if self.debug_config.is_enabled {
                self.error_manager.log_info("Empty program (only @CONFIG present)");
            }
            return Ok(script);
        }

        let t_extract  = Instant::now();
        let sections   = extract(&mut self)?;
        let extract_ms = t_extract.elapsed().as_secs_f64() * 1000.0;

        if self.debug_config.is_enabled {
            self.error_manager.log_debug_with(|| format!(
                "[GeneralParser] section-extract: {:.3} ms ({} sections)",
                extract_ms, sections.len(),
            ));
        }

        let t_parse   = Instant::now();
        let use_rayon = self.should_use_concurrent_parsing(&sections);

        if use_rayon {
            self.parse_sections_concurrent(sections, &mut script)?;
        } else {
            self.parse_sections_sequential(sections, &mut script)?;
        }

        let parse_ms = t_parse.elapsed().as_secs_f64() * 1000.0;
        let total_ms = t_total.elapsed().as_secs_f64() * 1000.0;

        if self.debug_config.is_enabled {
            self.error_manager.log_info_with(|| format!(
                "[GeneralParser] timings — extract: {:.3} ms | parse: {:.3} ms | total: {:.3} ms",
                extract_ms, parse_ms, total_ms,
            ));
        }

        self.ensure_security_section_exists(&mut script)?;
        Ok(script)
    }

    // ── Section parsing internals ─────────────────────────────────────────────

    fn should_use_concurrent_parsing(&self, sections: &[SectionData<'_>]) -> bool {
        if cfg!(target_arch = "wasm32") || !cfg!(feature = "rayon-support") { return false; }
        CONCURRENT_PARSING_ENABLED
            && self.allow_concurrent
            && sections.len() >= 2
            && !self.debug_config.is_verbose
            && !matches!(
                self.operational_settings.error_handling_strategy,
                ErrorHandlingStrategy::Halt
            )
    }

    fn extract_all_sections(&mut self) -> Result<Vec<SectionData<'static>>, ParseException> {
        let mut sections = Vec::new();
        while !self.is_at_end() {
            self.skip_non_meaningful_tokens();
            if self.is_at_end() { break; }

            // @CONFIG was replaced with blank lines by ConfigSectionHandler
            // before tokenisation.  No SectionConfig token will ever appear
            // here, so there is no skip-logic needed.

            let start_pos      = self.position;
            let (name, tokens) = self.extract_section()?;
            sections.push(SectionData { name, tokens: SectionTokens::Full(tokens), position: start_pos });
        }
        Ok(sections)
    }

    fn extract_section(&mut self) -> Result<(String, Vec<Token>), ParseException> {
        let section_name = match &self.current().token_type {
            TokenType::SectionDLM        => { self.advance(); "DLM"        }
            TokenType::SectionEnums      => { self.advance(); "ENUMS"      }
            TokenType::SectionImports    => { self.advance(); "IMPORTS"    }
            TokenType::SectionQuickFuncs => { self.advance(); "QUICKFUNCS" }
            TokenType::SectionData       => { self.advance(); "DATA"       }
            TokenType::SectionSecurity   => { self.advance(); "SECURITY"   }
            TokenType::SectionRaw        => { self.advance(); "RAW"        }
            TokenType::SectionSchema     => { self.advance(); "SCHEMA"     }
            other => return Err(ParseException::new(format!(
                "Expected section keyword, found: {}", other
            ))),
        };
        let packed = self.pack_section_tokens(section_name)?;
        Ok((section_name.to_string(), packed))
    }

    fn pack_section_tokens(&mut self, section_name: &str) -> Result<Vec<Token>, ParseException> {
        let section_id = SectionId::from_context_str(section_name);
        let mut packed = Vec::new();
        let mut depth  = 0i32;

        self.skip_non_meaningful_tokens();

        if self.current_matches_symbol('(') {
            packed.push(self.advance());
            depth = 1;
        } else {
            packed.push(Token::new(
                TokenType::Symbol('('),
                self.current().line,
                self.current().column,
                section_id,
            ));
            depth = 1;
        }

        while !self.is_at_end() && depth > 0 {
            let tok = self.current();
            if depth == 1 && self.is_section_keyword_token(tok) {
                packed.push(Token::new(
                    TokenType::Symbol(')'),
                    tok.line, tok.column, section_id,
                ));
                break;
            }
            match &tok.token_type {
                TokenType::Symbol('(') => depth += 1,
                TokenType::Symbol(')') => depth -= 1,
                _ => {}
            }
            packed.push(self.advance());
            if depth == 0 { break; }
        }

        let last_line   = packed.last().map(|t| t.line).unwrap_or(1);
        let last_column = packed.last().map(|t| t.column + 1).unwrap_or(1);
        packed.push(Token::eof(last_line, last_column));
        Ok(packed)
    }

    fn parse_sections_sequential(
        &self,
        sections: Vec<SectionData<'_>>,
        script:   &mut Document,
    ) -> Result<(), ParseException> {
        for section in sections {
            self.parse_and_assign_section(&section, script)?;
        }
        Ok(())
    }

    fn parse_sections_concurrent(
        &self,
        sections: Vec<SectionData<'_>>,
        script:   &mut Document,
    ) -> Result<(), ParseException> {
        #[cfg(all(not(target_arch = "wasm32"), feature = "rayon-support"))]
        {
            use rayon::prelude::*;
            let results: Vec<(String, Arena, Result<ParsedSection, ParseException>)> = sections
                .into_par_iter()
                .map(|section| {
                    let mut arena = Arena::new();
                    let result = self.parse_section_inner(&section, &mut arena);
                    (section.name, arena, result)
                })
                .collect();
            for (name, arena, result) in results {
                match result {
                    Ok(parsed) => {
                        let offsets = script.arena.append_owned(arena);
                        self.assign_section_to_document(parsed.shifted(offsets), script);
                    }
                    Err(e) => self.handle_section_error(&name, e)?,
                }
            }
            Ok(())
        }
        #[cfg(any(target_arch = "wasm32", not(feature = "rayon-support")))]
        self.parse_sections_sequential(sections, script)
    }

    /// Parses one section, adding its nodes to `arena`.
    ///
    /// The section parser borrows `arena` for the length of the parse, so the ids it issues are
    /// final ids of that arena. A section that yields nothing leaves no nodes behind.
    fn parse_section_inner(
        &self,
        section: &SectionData<'_>,
        arena: &mut Arena,
    ) -> Result<ParsedSection, ParseException> {
        if !self.is_section_allowed(&section.name) {
            return Err(ParseException::new(format!(
                "@{} is not allowed with current feature settings", section.name
            )));
        }
        if !self.is_section_valid_for_version(&section.name) {
            return Err(ParseException::new(format!(
                "@{} is not supported in the current version", section.name
            )));
        }

        let t = Instant::now();

        // Helper: either propagate our isolated EM or let each sub-parser
        // acquire the shared singleton via its own new().
        macro_rules! make_section_parser {
            ($Parser:ident, $tokens:expr) => {
                if self.propagate_error_manager {
                    $Parser::new_with_error_manager(
                        $tokens,
                        self.operational_settings,
                        self.error_manager.clone(),
                    )
                } else {
                    $Parser::new($tokens, self.operational_settings)
                }
            };
        }

        // For a parser that reads either kind of token: the compact view is handed over as it is.
        macro_rules! run_on_source {
            ($Parser:ident, |$parser:ident| $body:expr) => {
                match &section.tokens {
                    SectionTokens::Full(tokens) => {
                        let mut $parser = make_section_parser!($Parser, tokens);
                        $body
                    }
                    SectionTokens::Compact(view) => {
                        let error_manager = if self.propagate_error_manager {
                            self.error_manager.clone()
                        } else {
                            ErrorManager::get_shared_instance()
                        };
                        let mut $parser =
                            $Parser::from_source(*view, self.operational_settings, error_manager);
                        $body
                    }
                }
            };
        }

        macro_rules! parse_into_arena {
            ($parser:ident) => {{
                let mark = arena.mark();
                $parser.swap_arena(arena);
                let parsed = $parser.parse_section_doc();
                $parser.swap_arena(arena);
                if parsed.is_none() {
                    arena.truncate(mark);
                }
                parsed
            }};
        }

        let result = match section.name.as_str() {
            "DLM"        => Ok(ParsedSection::DLM(run_on_source!(DlmSectionParser, |parser| parser.parse_section()))),
            "ENUMS"      => Ok(ParsedSection::Enums(run_on_source!(EnumsSectionParser, |parser| parser.parse_section()))),
            "IMPORTS"    => Ok(ParsedSection::Imports(run_on_source!(ImportsSectionParser, |parser| parser.parse_section()))),
            "QUICKFUNCS" => {
                let tokens = section.tokens.full();
                let mut parser = make_section_parser!(QuickFuncsSectionParser, &tokens);
                Ok(ParsedSection::QuickFuncs(parse_into_arena!(parser)))
            }
            "DATA"       => {
                let tokens = section.tokens.full();
                let mut parser = make_section_parser!(DataSectionParser, &tokens);
                Ok(ParsedSection::Data(parse_into_arena!(parser)))
            }
            "SECURITY" => Ok(ParsedSection::Security(run_on_source!(SecuritySectionParser, |parser| parse_into_arena!(parser)))),
            "RAW"      => Ok(ParsedSection::Raw(run_on_source!(RawSectionParser, |parser| parse_into_arena!(parser)))),
            "SCHEMA"     => run_on_source!(SchemaSectionParser, |schema_parser| {
                let block = parse_into_arena!(schema_parser);
                // A malformed @SCHEMA must not silently vanish: an absent
                // schema means NO validation, so a typo would quietly switch
                // checking off for the whole file. Under Halt, refuse.
                match schema_parser.first_error() {
                    Some(msg) if self.operational_settings.error_handling_strategy
                        == ErrorHandlingStrategy::Halt =>
                    {
                        Err(ParseException::new(format!("@SCHEMA is malformed: {}", msg)))
                    }
                    _ => Ok(ParsedSection::Schema(block)),
                }
            }),
            _ => Err(ParseException::new(format!("Unknown section: @{}", section.name))),
        };

        if self.debug_config.is_enabled {
            self.error_manager.log_debug_with(|| format!(
                "[GeneralParser] @{}: {:.3} ms",
                section.name,
                t.elapsed().as_secs_f64() * 1000.0,
            ));
        }
        result
    }

    fn parse_and_assign_section(
        &self,
        section: &SectionData<'_>,
        script:  &mut Document,
    ) -> Result<(), ParseException> {
        match self.parse_section_inner(section, &mut script.arena) {
            Ok(parsed) => { self.assign_section_to_document(parsed, script); Ok(()) }
            Err(e)     => self.handle_section_error(&section.name, e),
        }
    }

    /// Puts a parsed section in the document. Its ids must already name nodes of the document's
    /// arena.
    fn assign_section_to_document(&self, parsed: ParsedSection, document: &mut Document) {
        match parsed {
            ParsedSection::DLM(r)        => document.dlm             = r,
            ParsedSection::Enums(r)      => document.enums           = r,
            ParsedSection::Imports(r)    => document.imports         = r,
            ParsedSection::QuickFuncs(r) => document.quick_functions = r,
            ParsedSection::Data(r)       => document.data            = r,
            ParsedSection::Security(r)   => document.security        = r,
            ParsedSection::Raw(r)        => document.raw.extend(r),
            ParsedSection::Schema(r)     => document.schema          = r,
        }
    }

    fn handle_section_error(
        &self,
        section_name: &str,
        error: ParseException,
    ) -> Result<(), ParseException> {
        self.error_manager.log_error_with(|| format!(
            "Error parsing @{}: {}", section_name, error.message()
        ));
        match self.operational_settings.error_handling_strategy {
            ErrorHandlingStrategy::Halt => Err(error),
            ErrorHandlingStrategy::Continue | ErrorHandlingStrategy::Recover => Ok(()),
        }
    }

    #[inline] fn is_section_allowed(&self, name: &str) -> bool {
        match name {
            "DLM"               => self.has_dlm_enabled,
            "IMPORTS"           => self.has_imports_enabled,
            "QUICKFUNCS"        => self.has_quickfuncs_enabled,
            "ENUMS"             => self.has_enums_enabled,
            "DATA" | "SECURITY" => true,
            "RAW"               => self.has_raw_enabled,
            "SCHEMA"            => self.has_schema_enabled,
            _                   => false,
        }
    }

    #[inline] fn is_section_valid_for_version(&self, name: &str) -> bool {
        VersionConstraints::new().is_valid_section_type(name)
    }

    fn ensure_security_section_exists(
        &self,
        script: &mut Document,
    ) -> Result<(), ParseException> {
        let has_encryptor = script
            .dlm
            .as_ref()
            .map(|d| d.modules.iter().any(|m| matches!(m.module_type, DLMModuleType::DEncryptor)))
            .unwrap_or(false);

        // Only a file with an encryptor module needs a security section, and the utility works on
        // the owned type, so that file's section is exported, completed and imported again.
        if !has_encryptor { return Ok(()); }

        let owned = script.security.take().map(|section| section.export(&script.arena));
        let ensured = SecurityUtilities::ensure_valid_security_section(owned, script.dlm.as_ref());
        script.security = Some(DocSecurity::from_owned(&mut script.arena, &ensured));
        Ok(())
    }

    fn validate_version_compatibility(&self) -> Result<(), ParseException> { Ok(()) }

    #[inline] fn current(&self) -> &Token {
        self.tokens.get(self.position).unwrap_or_else(|| self.tokens.last().unwrap())
    }
    /// Returns the current token and moves past it.
    ///
    /// The tokens are consumed once, front to back (`position` never goes back), so a consumed
    /// slot is left holding an `EndOfFile` placeholder instead of paying for a clone. Cloning
    /// cost one allocation for every identifier, string and comment token. The final
    /// `EndOfFile` token is never moved: `is_at_end` and `current` keep reading it.
    fn advance(&mut self) -> Token {
        let Some(slot) = self.tokens.get_mut(self.position) else {
            // Past the end of a stream that has no `EndOfFile`: same as before, hand back a
            // copy of the last token.
            let token = self.current().clone();
            if !self.is_at_end() { self.position += 1; }
            return token;
        };
        if matches!(slot.token_type, TokenType::EndOfFile) {
            return slot.clone();
        }
        let token = std::mem::replace(slot, Token::eof(0, 0));
        self.position += 1;
        token
    }
    #[inline] fn is_at_end(&self) -> bool {
        matches!(self.current().token_type, TokenType::EndOfFile)
    }
    #[inline] fn current_matches_symbol(&self, expected: char) -> bool {
        matches!(self.current().token_type, TokenType::Symbol(c) if c == expected)
    }
    #[inline] fn is_section_keyword_token(&self, token: &Token) -> bool {
        matches!(
            token.token_type,
            TokenType::SectionConfig
                | TokenType::SectionDLM
                | TokenType::SectionEnums
                | TokenType::SectionImports
                | TokenType::SectionQuickFuncs
                | TokenType::SectionData
                | TokenType::SectionSecurity
                | TokenType::SectionRaw
                | TokenType::SectionSchema
        )
    }
    #[inline] fn skip_non_meaningful_tokens(&mut self) {}
            }

/// The compact entries left for the sections after `@CONFIG` and the comments are taken out, the
/// token count the full path would see, and whether that count includes an added end marker.
fn compact_rest(split: &CompactConfigSplit) -> (Vec<u32>, usize, bool) {
    let shapes = &split.shapes;
    let rest: Vec<u32> = (0..split.config.start)
        .chain(split.config.end..shapes.len())
        .filter(|&i| shapes[i] != Shape::Comment)
        .map(|i| i as u32)
        .collect();
    // The comment filter ends the stream with an EOF if it has none.
    let added_eof = rest.last().map_or(true, |&i| shapes[i as usize] != Shape::End);
    let count = rest.len() + usize::from(added_eof);
    (rest, count, added_eof)
}

/// The sections `extract_all_sections` finds, as views of the compact stream. Every rule here
/// mirrors `extract_section` and `pack_section_tokens`.
fn extract_compact<'c>(
    compact: &'c CompactTokens<'c>,
    split: &CompactConfigSplit,
    rest: &'c [u32],
    added_eof: bool,
) -> Result<Vec<SectionData<'c>>, ParseException> {
    let shape = |k: usize| split.shapes[rest[k] as usize];
    let at_end = |k: usize| k >= rest.len() || shape(k) == Shape::End;
    // Where the parser's current token is, for synthesized parentheses.
    let place = |k: usize| match rest.get(k).or_else(|| rest.last()) {
        Some(&entry) => {
            let t = &compact.tokens[entry as usize];
            let past_end = usize::from(k >= rest.len() && added_eof);
            (t.line as usize, t.column as usize + past_end)
        }
        None => (1, 1),
    };

    let mut sections = Vec::new();
    let mut k = 0;
    while !at_end(k) {
        let start_pos = k;
        let section_name = match compact.kind_at(rest[k] as usize) {
            Kind::Section(SectionId::Dlm)        => "DLM",
            Kind::Section(SectionId::Enums)      => "ENUMS",
            Kind::Section(SectionId::Imports)    => "IMPORTS",
            Kind::Section(SectionId::QuickFuncs) => "QUICKFUNCS",
            Kind::Section(SectionId::Data)       => "DATA",
            Kind::Section(SectionId::Security)   => "SECURITY",
            Kind::Section(SectionId::Raw)        => "RAW",
            Kind::Section(SectionId::Schema)     => "SCHEMA",
            _ => {
                let mut found = Vec::with_capacity(1);
                compact.push_entry(rest[k] as usize, &mut found);
                return Err(ParseException::new(format!(
                    "Expected section keyword, found: {}", found[0].token_type
                )));
            }
        };
        k += 1;
        let section_id = SectionId::from_context_str(section_name);
        let has_open = !at_end(k) && shape(k) == Shape::OpenParen;
        let first = if has_open { k + 1 } else { k };

        // The section ends at its matching ')', the next section keyword or the end.
        let mut depth = 1i32;
        let mut end = first;
        let mut cut_by_keyword = false;
        while !at_end(end) && depth > 0 {
            let s = shape(end);
            if depth == 1 && matches!(s, Shape::SectionKeyword | Shape::ConfigKeyword) {
                cut_by_keyword = true;
                break;
            }
            match s {
                Shape::OpenParen => depth += 1,
                Shape::CloseParen => depth -= 1,
                _ => {}
            }
            end += 1;
        }

        let open = (!has_open).then(|| place(k));
        let close = cut_by_keyword.then(|| place(end));
        let view = CompactSection::new(compact, &rest[k..end], open, close, section_id);
        sections.push(SectionData {
            name: section_name.to_string(),
            tokens: SectionTokens::Compact(view),
            position: start_pos,
        });
        k = end;
    }
    Ok(sections)
}

#[cfg(test)]
mod compact_sections_tests {
    use super::*;
    use crate::Compiler::Core::Config::ConfigSectionHandler;
    use crate::Compiler::Core::Tokenizer::config_token_splitter::split_config_compact;
    use crate::Compiler::Core::Tokenizer::{split_config_tokens, Tokenizer};

    /// The compact path splits off `@CONFIG` and extracts sections exactly as the full
    /// one does, over raw compact entries as a normal build scans them.
    #[test]
    fn compact_sections_match_full_sections() {
        const INPUTS: &[&str] = &[
            "",
            "a = 1",
            "@DATA",
            "@DATA(",
            "@DATA( a = 1",
            "@CONFIG",
            "@CONFIG(",
            "@DATA(\n  a = 1\n)",
            "@DATA())\n@ENUMS( )",
            "@DATA( a = ((1) )\n@ENUMS( E { A } )",
            "@DATA( @CONFIG( ) )",
            "@DATA a = 1\n@ENUMS( E { A } )",
            "@CONFIG version\n@DATA(\n)",
            "@CONFIG(\n  x -> 1\n@DATA( a = 1 )",
            "@CONFIG(\n  version -> \"1.0.0\"\n)\n@DATA(\n  a = 1\n)",
            "@CONFIG( version -> \"1.0.0\" ) @CONFIG( ) @DATA( )",
            "// c\n@DATA( // c\n  a = (1 + 2) // c\n) // c",
            "@ENUMS( E { A = 1 } )\n@QUICKFUNCS( ~f<int>(a<int>) { return a } )\n@DATA( x = f(1) )\n@SECURITY( encryption -> \"none\" )",
        ];
        for input in INPUTS {
            let settings = OperationalSettings::default();
            let errors = ErrorManager::get_shared_instance();
            let full = split_config_tokens(Tokenizer::new(input, &settings).tokenize().tokens);
            let compact = Tokenizer::new(input, &settings).without_testing_mode().tokenize_compact();
            let split = split_config_compact(&compact);
            assert_eq!(format!("{:?}", full.config_tokens), format!("{:?}", split.config_tokens), "config of {input:?}");

            let config = ConfigSectionHandler::new_with_error_manager(None, errors.clone())
                .process_config_tokens(&split.config_tokens);
            let mut parser = GeneralParser::new_for_lsp(
                full.rest_tokens,
                &config.config_section,
                &config.operational_settings,
                errors,
            )
            .expect("parser");
            let count = parser.tokens.len();
            let expected = parser.extract_all_sections();
            let (rest, compact_count, added_eof) = compact_rest(&split);
            let got = extract_compact(&compact, &split, &rest, added_eof);
            assert_eq!(count, compact_count, "token count of {input:?}");
            assert_eq!(format!("{expected:?}"), format!("{got:?}"), "sections of {input:?}");
        }
    }
}
