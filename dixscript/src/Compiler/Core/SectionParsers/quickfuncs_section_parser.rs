// ============================================================================
// NOTICE: Full documentation, design decisions, and fix history for this file
// live in docs/dixscript/compiler.md, section "Compiler/Core/SectionParsers/quickfuncs_section_parser.rs"
// ============================================================================
//!  Parser for the `@QuickFunctions(...)`
//! ```text,no_run
//! SPEC (BENF grammar):
//!   QuickFuncsSection ::= "@QUICKFUNCS(" QuickFunc* ")"
//!  QuickFunc         ::= "~" Identifier TypeAnnotation? ScopeDeclaration? FunctionSignature FunctionBody
//!   TypeAnnotation    ::= "<" DataType ">"
//!   ScopeDeclaration  ::= "=>" ScopeTarget ("," ScopeTarget)*
//!  ScopeTarget       ::= "global" | QualifiedIdentifier
//!   FunctionSignature ::= "(" ParameterList? ")"
//!   ParameterList     ::= Parameter ("," Parameter)*
//!   Parameter         ::= Identifier TypeAnnotation? ("=" DefaultValue)?
//!   FunctionBody      ::= "{" Statement* ReturnStatement "}"
//!  ```
//! All dotted identifier chains (A.B.C) become QualifiedIdentifier.
//! The semantic analyzer resolves them (enum access, static call, property access, import, etc.).
//! Error strategies: Halt = stop immediately; Continue = collect all errors; Recover = sync and resume.
//!
//! # Values are built in an arena
//!
//! The parser owns an [`Arena`]. Every value, expression and statement is built there as a node,
//! the functions are kept as [`DocQuickFunction`] records that hold the ids, and
//! [`QuickFuncsSectionParser::parse_section`] exports the finished section once, at the end, as
//! the owned [`QuickFuncsSection`]. The public interface and the result are the same as before
//! the parser used an arena; `tests/quickfuncs_parser_tests.rs` pins them.
//!
//! A list is only known to be complete when its closing token is reached, so statement blocks,
//! function arguments, array literals, object literals and tuple constructors collect the ids of
//! their finished children on a scratch stack and store the run in the arena once. Each of those
//! parsers records the stack height when it starts and truncates the stack back to it on every
//! way out, so an early return cannot leave stray entries for the list that encloses it.
//!
//! An interpolated string parses each placeholder with a sub-parser. The sub-parser is handed
//! this parser's arena for the duration of the call, so its nodes belong to the same arena.

use crate::Compiler::AST::{QuickFuncsSection, Position, DataType, ElemType, DeclarationType};
use crate::Compiler::AST::arena::{
    Arena, DocQuickFuncParam, DocQuickFuncs, DocQuickFunction, ExprId, ExprList, ExprNode,
    ObjectPropNode, StmtId, StmtList, StmtNode, SwitchCaseNode, ValueId, ValueNode,
};
use crate::Compiler::Core::{OperationalSettings, ErrorHandlingStrategy};
use crate::ErrorManager::{ErrorManager, ParseErrorType, DebugConfig};
use crate::Compiler::Core::Tokenizer::{Token, TokenType};
use crate::Compiler::Core::Tokenizer::token::SectionId;
use crate::Utilities::{Keywords, bounded_estimate, section_estimate};
use std::collections::HashMap;

const MAX_ITERATIONS_PER_TOKEN: usize = 3;
const ABSOLUTE_MAX_ITERATIONS: usize = 1_000_000;
const MAX_STUCK_COUNT: usize = 3;
// Same guard, same limit, as data_section_parser.rs's MAX_CONTAINER_NESTING_DEPTH
// -- this parser has its own entirely separate parse_array_literal /
// parse_object_literal (not shared with the DATA section parser), so it
// needed its own separate depth guard too. See parse_array_literal's own
// comment for why this file needed one at all.
const MAX_CONTAINER_NESTING_DEPTH: usize = 64;

crate::Utilities::LazyStatic::lazy_static! {
    static ref OPERATOR_PRECEDENCE: HashMap<&'static str, (i32, bool)> = {
        let mut m = HashMap::new();
        m.insert("**",  (13, true));
        m.insert("*",   (12, false));
        m.insert("/",   (12, false));
        m.insert("%",   (12, false));
        m.insert("%%",  (12, false));
        m.insert("%&",  (12, false));
        m.insert("&%",  (12, false));
        m.insert("+",   (11, false));
        m.insert("-",   (11, false));
        m.insert("<<",  (10, false));
        m.insert(">>",  (10, false));
        m.insert(">",   (9,  false));
        m.insert("<",   (9,  false));
        m.insert(">=",  (9,  false));
        m.insert("<=",  (9,  false));
        m.insert("==",  (8,  false));
        m.insert("!=",  (8,  false));
        m.insert("&",   (7,  false));
        m.insert("^",   (6,  false));
        m.insert("|",   (5,  false));
        m.insert("&&",  (4,  false));
        m.insert("and", (4,  false));
        m.insert("||",  (3,  false));
        m.insert("or",  (3,  false));
        m
    };

    // Compiled once at first use, reused forever, zero per-call allocation.
    static ref INTERP_PLACEHOLDER_RE: regex::Regex =
        regex::Regex::new(r"\{([^}]+)\}").expect("INTERP_PLACEHOLDER_RE compile failed");

    static ref INTERP_METHOD_CALL_RE: regex::Regex =
        regex::Regex::new(r"^(\w+)\.(\w+)\(\)$").expect("INTERP_METHOD_CALL_RE compile failed");

    static ref INTERP_PROPERTY_RE: regex::Regex =
        regex::Regex::new(r"^(\w+)\.(\w+)$").expect("INTERP_PROPERTY_RE compile failed");
}

/// Parser for the `@QUICKFUNCS(...)` section.
///
/// Create it over the section's tokens and call [`parse_section`](Self::parse_section).
pub struct QuickFuncsSectionParser<'a> {
    tokens: &'a [Token],
    operational_settings: &'a OperationalSettings,
    error_manager: ErrorManager,
    debug_config: DebugConfig,
    position: usize,
    last_position: usize,
    stuck_count: usize,
    iteration_count: usize,
    pending_angle: bool,
    pending_equal: bool, // set when '=' was consumed as part of a '>>=' token
        current_container_nesting_depth: usize,
    /// Every node of the section is built here; `parse_section` exports the finished section.
    arena: Arena,
    /// Ids of the finished children of the list being parsed. See the module docs.
    scratch_values: Vec<ValueId>,
    scratch_exprs: Vec<ExprId>,
    scratch_props: Vec<ObjectPropNode>,
    scratch_stmts: Vec<StmtId>,
}

// =============================================================================
// Construction
// =============================================================================

impl<'a> QuickFuncsSectionParser<'a> {
        /// Creates a parser that reports diagnostics to the process-wide shared [`ErrorManager`].
    ///
    /// Use [`new_with_error_manager`](Self::new_with_error_manager) to report to a specific one.
    pub fn new(tokens: &'a [Token], operational_settings: &'a OperationalSettings) -> Self {
        Self::new_with_error_manager(tokens,operational_settings,ErrorManager::get_shared_instance())
    }
        /// Creates a parser that reports diagnostics to `error_manager`.
    ///
    /// The parser stops after three times the token count in steps, capped at 1,000,000, so
    /// malformed input cannot make it loop forever.
pub fn new_with_error_manager(
    tokens: &'a [Token],
    operational_settings: &'a OperationalSettings,
    error_manager: ErrorManager,
) -> Self {
    let debug_config = DebugConfig::from_debug_mode(operational_settings.debug_mode);

    if debug_config.is_enabled {
        error_manager.log_debug_with(|| format!(
            "QuickFunctions parser: {} tokens, strategy: {:?}",
            tokens.len(),
            operational_settings.error_handling_strategy
        ));
    }

    QuickFuncsSectionParser {
        tokens,
        operational_settings,
        error_manager,
        debug_config,
        position: 0,
        last_position: usize::MAX,
        stuck_count: 0,
        iteration_count: 0,
        pending_angle: false,
        pending_equal: false,
                current_container_nesting_depth: 0,
        arena: Arena::new(),
        scratch_values: Vec::new(),
        scratch_exprs: Vec::new(),
        scratch_props: Vec::new(),
        scratch_stmts: Vec::new(),
    }
}

    // =============================================================================
    // Main entry point
    // =============================================================================

    /// Exchanges the arena this parser builds into with `arena`. The general parser lends
    /// the document's arena for the length of a parse and takes it back afterwards.
    pub(crate) fn swap_arena(&mut self, arena: &mut Arena) {
        std::mem::swap(&mut self.arena, arena);
    }

    /// Consumes the parser and returns its arena, which holds every node of the section
    /// that [`parse_section_doc`](Self::parse_section_doc) returned.
    pub fn into_arena(self) -> Arena {
        self.arena
    }

    /// Parses the section and returns it.
    ///
    /// Under the `halt` error strategy a parse error ends the section and the result is `None`.
    /// Under `continue` and `recover` the parser keeps going and returns the functions it could
    /// read.
    pub fn parse_section(&mut self) -> Option<QuickFuncsSection> {
        let section = self.parse_section_doc()?;
        Some(section.export(&self.arena))
    }

    /// Parses the section and leaves it in the parser's own arena, returning it as a
    /// [`DocQuickFuncs`] whose ids name nodes there.
    ///
    /// This is [`parse_section`](Self::parse_section) without the final export. Take the arena
    /// with [`into_arena`](Self::into_arena) afterwards: a caller that parses several sections
    /// appends their arenas to one with [`Arena::append`] and moves each section with its
    /// `shifted` method. The error handling is the same as in `parse_section`.
    pub fn parse_section_doc(&mut self) -> Option<DocQuickFuncs> {
        if self.debug_config.is_enabled {
            self.error_manager.log_debug("QuickFunctions: beginning section parse");
        }

        let section_start_token = self.current().clone();
        let section_start_pos = Position::from_token(&section_start_token);

        let mut functions = Vec::with_capacity(section_estimate(2, self.tokens.len(), 50));

        if self.check_symbol('(') {
            self.advance();
        }

        let max_iterations = (self.tokens.len() * MAX_ITERATIONS_PER_TOKEN)
            .min(ABSOLUTE_MAX_ITERATIONS);

        while !self.is_at_end() && !self.check_symbol(')') && self.iteration_count < max_iterations {
            self.skip_whitespace();
            if self.is_at_end() || self.check_symbol(')') {
                break;
            }

            self.iteration_count += 1;
            let position_before = self.position;

            if self.check_symbol('~') {
                match self.parse_function() {
                    Some(func) => {
                        if self.debug_config.is_enabled {
                            self.error_manager.log_debug_with(|| format!(
                                "QuickFunctions: parsed '{}'",
                                func.name
                            ));
                        }
                        functions.push(func);
                    }
                    None => {
                        if self.operational_settings.error_handling_strategy
                            == ErrorHandlingStrategy::Halt
                        {
                            return None;
                        }
                    }
                }
            } else {
                let current = self.current().clone();

                if matches!(current.token_type, TokenType::Symbol(';' | ',')) {
                    self.advance();
                    continue;
                }

                self.error_manager.add_parse_error(
                    ParseErrorType::UnexpectedToken,
                    format!(
                        "Expected '~' to start function definition, found {}",
                        current.get_token_value()
                    ),
                    current.line,
                    current.column,
                    Some("Each QuickFunction must begin with '~'".to_string()),
                    self.get_source_line(&current),
                );

                if self.operational_settings.error_handling_strategy
                    == ErrorHandlingStrategy::Halt
                {
                    return None;
                }

                self.advance();
            }

            if position_before == self.position && !self.is_at_end() {
                self.advance();
            }
        }

        if self.debug_config.is_enabled {
            self.error_manager.log_debug_with(|| format!(
                "QuickFunctions: section complete, {} functions",
                functions.len()
            ));
        }

        Some(DocQuickFuncs { functions, position: section_start_pos })
    }

    // =============================================================================
    // Function structure parsing
    // =============================================================================

    /// Parse a complete function definition: `~name<type> => scope (params) { body }`
    fn parse_function(&mut self) -> Option<DocQuickFunction> {
        let function_start_pos = Position::from_token(self.current());

        if !self.expect_symbol('~') {
            return None;
        }

        let name_token = self.current().clone();
        let function_name = match &name_token.token_type {
            TokenType::Identifier(id) => id.to_string(),
            _ => {
                self.error_manager.add_parse_error(
                    ParseErrorType::MissingToken,
                    "Expected function name after '~'".to_string(),
                    name_token.line,
                    name_token.column,
                    Some("Provide a valid identifier as the function name".to_string()),
                    self.get_source_line(&name_token),
                );
                return None;
            }
        };

        self.advance();
        self.skip_whitespace();

        if self.debug_config.is_enabled {
            self.error_manager.log_debug_with(|| format!("QuickFunctions: parsing '{}'", function_name));
        }

        let return_type = if self.check_symbol('<') { self.parse_return_type() } else { None };
        self.skip_whitespace();

        let scope_list = if self.check_arrow() {
            self.parse_scope_declaration()
        } else {
            Some(vec!["global".to_string()])
        };
        self.skip_whitespace();

        let parameters = if self.check_symbol('(') {
            self.parse_parameters()
        } else {
            Vec::new()
        };
        self.skip_whitespace();

        if !self.check_symbol('{') {
            self.error_manager.add_parse_error(
                ParseErrorType::MissingToken,
                format!("Expected '{{' to open body of function '{}'", function_name),
                self.current().line,
                self.current().column,
                Some("Add '{' after the parameter list".to_string()),
                self.get_source_line(self.current()),
            );
            return None;
        }

        let body = self.parse_statement_block();

        if self.debug_config.is_enabled {
            self.error_manager.log_debug_with(|| format!(
                "QuickFunctions: '{}' done — return={:?}, params={}, stmts={}",
                function_name,
                return_type,
                parameters.len(),
                body.len()
            ));
        }

        Some(DocQuickFunction {
            name: function_name,
            return_type,
            scope_list,
            parameters,
            body,
            position: function_start_pos,
        })
    }

    fn parse_return_type(&mut self) -> Option<DataType> {
        self.parse_type_annotation()
    }

    /// Parse `=> global` or `=> data.users, data.posts`.
    fn parse_scope_declaration(&mut self) -> Option<Vec<String>> {
        let mut scopes = Vec::new();

        if !self.check_arrow() {
            return Some(scopes);
        }
        self.advance(); // consume '=>'

        loop {
            self.skip_whitespace();
            let token = self.current().clone();

            let scope_path = match &token.token_type {
                // Keyword: only "global" or contextually-allowed keywords are valid
                TokenType::Keyword(kw) => {
                    // *kw: &'static str, compare directly, no .as_str() needed
                    if *kw == "global" {
                        self.advance();
                        Some("global".to_string())
                    } else if Keywords::can_be_identifier_in_context(kw, "QUICKFUNCS") {
                        self.parse_dotted_path()
                    } else {
                        self.error_manager.add_parse_error(
                            ParseErrorType::UnexpectedToken,
                            format!("Cannot use reserved keyword '{}' in scope path", kw),
                            token.line,
                            token.column,
                            None,
                            self.get_source_line(&token),
                        );
                        None
                    }
                }
                TokenType::Identifier(_) => self.parse_dotted_path(),
                _ => {
                    self.error_manager.add_parse_error(
                        ParseErrorType::UnexpectedToken,
                        format!(
                            "Expected scope identifier or 'global' after '=>', found {}",
                            token.get_token_value()
                        ),
                        token.line,
                        token.column,
                        None,
                        self.get_source_line(&token),
                    );
                    None
                }
            };

            if let Some(path) = scope_path {
                scopes.push(path);
            } else {
                break;
            }

            self.skip_whitespace();
            if self.check_symbol(',') {
                self.advance();
            } else {
                break;
            }
        }

        if self.debug_config.is_verbose {
            self.error_manager.log_debug_with(|| format!(
                "QuickFunctions: scopes = {:?}",
                scopes
            ));
        }

        Some(scopes)
    }

    /// Parse `(x<int>, y<float> = 42, z)`.
fn parse_parameters(&mut self) -> Vec<DocQuickFuncParam> {
    let mut parameters = Vec::with_capacity(bounded_estimate(2, self.tokens.len(), 100));

    if !self.expect_symbol('(') {
        return parameters;
    }
    self.skip_whitespace();

    if self.check_symbol(')') {
        self.advance();
        return parameters;
    }

    loop {
        self.skip_whitespace();
        let param_start_pos = Position::from_token(self.current());

        // ── parameter name ────────────────────────────────────────────────
        let param_name_opt: Option<String> = match &self.current().token_type {
            TokenType::Identifier(id) => {
                let name = id.to_string();
                self.advance();
                Some(name)
            }
            TokenType::Keyword(kw)
                if Keywords::can_be_identifier_in_context(kw, "QUICKFUNCS") =>
            {
                let name = kw.to_string();
                self.advance();
                if self.debug_config.is_verbose {
                    self.error_manager.log_debug_with(|| format!(
                        "QuickFunctions: keyword '{}' accepted as parameter name", name
                    ));
                }
                Some(name)
            }
            _ => {
                let cur = self.current().clone();
                self.error_manager.add_parse_error(
                    ParseErrorType::MissingToken,
                    "Expected parameter name".to_string(),
                    cur.line, cur.column, None,
                    self.get_source_line(&cur),
                );
                None
            }
        };

        if param_name_opt.is_none() {
            break;
        }
        let param_name = param_name_opt.unwrap();
        self.skip_whitespace();

        // ── optional type annotation ──────────────────────────────────────
        let mut param_type: Option<DataType> = None;
        let mut default_value: Option<ExprId> = None;

        if self.check_symbol('<') {
            self.advance(); // consume outer '<'
            self.skip_whitespace();

            let type_token = self.current().clone();

            let type_lower = match &type_token.token_type {
                TokenType::Keyword(kw)    => Some(kw.to_lowercase()),
                TokenType::Identifier(id) => Some(id.to_lowercase()),
                _ => None,
            };

            let base_dt: Option<DataType> = if let Some(ref s) = type_lower {
                let dt = Self::str_to_data_type(s);
                if dt.is_none() {
                    self.error_manager.add_parse_error(
                        ParseErrorType::InvalidType,
                        format!("Invalid parameter type '{}'", s),
                        type_token.line, type_token.column, None,
                        self.get_source_line(&type_token),
                    );
                }
                dt
            } else {
                self.error_manager.add_parse_error(
                    ParseErrorType::InvalidType,
                    format!(
                        "Expected type keyword inside '<>', found {}",
                        type_token.get_token_value()
                    ),
                    type_token.line, type_token.column, None,
                    self.get_source_line(&type_token),
                );
                None
            };

            // Consume the base type token
            self.advance();
            self.skip_whitespace();

            // ── Typed-collection inner type: <array<int>>, <tuple<int,bool>> ──
            param_type = match base_dt {
                Some(DataType::Array) if self.check_symbol('<') => {
                    self.parse_typed_collection_qf("array")
                }
                Some(DataType::Tuple) if self.check_symbol('<') => {
                    self.parse_typed_collection_qf("tuple")
                }
                other => other,
            };
            self.skip_whitespace();

            // ── Default value INSIDE the annotation: name<int = 42> ──
            // Guard: when pending_angle is true, '>>'' was just consumed for the inner
            // typed-collection close; the outer '>' is still pending. Any '=' we see
            // here belongs OUTSIDE the annotation, not inside it.
            if !self.pending_angle && self.check_symbol('=') {
                self.advance();
                self.skip_whitespace();
                default_value = Some(self.parse_expression(0));
                self.skip_whitespace();
            }

            // ── Close outer '>', handles ">>" split from nested typed collection ──
            if !self.match_and_consume_closing_angle() {
                let cur = self.current().clone();
                self.error_manager.add_parse_error(
                    ParseErrorType::MissingToken,
                    "Expected '>' to close parameter type annotation".to_string(),
                    cur.line, cur.column, None,
                    self.get_source_line(&cur),
                );
                // Error recovery: keep going rather than breaking the whole param list
            }
        }

        self.skip_whitespace();

        // ── Default value OUTSIDE the type annotation: name = expr ──
        // Also handles the case where '=' was fused into a '>>=' token: pending_equal is
        // true after match_and_consume_closing_angle consumed '>>=' for the inner close.
        if (self.check_symbol('=') || self.pending_equal) && default_value.is_none() {
            if self.pending_equal {
                // The '=' was already consumed as part of '>>=', clear the flag.
                self.pending_equal = false;
            } else {
                self.advance(); // consume the actual '=' token
            }
            self.skip_whitespace();
            default_value = Some(self.parse_expression(0));
            self.skip_whitespace();
        }

        if self.debug_config.is_verbose {
            self.error_manager.log_debug_with(|| format!(
                "QuickFunctions: param '{}' type={:?} has_default={}",
                param_name, param_type, default_value.is_some()
            ));
        }

        parameters.push(DocQuickFuncParam { name: param_name, data_type: param_type, default_value: default_value, position: param_start_pos });

        if self.check_symbol(',') {
            self.advance();
        } else {
            break;
        }
    }

    if !self.expect_symbol(')') {
        return parameters;
    }

    parameters
}

    // =============================================================================
    // Statement block
    // =============================================================================

        fn parse_statement_block(&mut self) -> StmtList {
        let base = self.scratch_stmts.len();
        let result = self.parse_statement_block_inner(base);
        self.scratch_stmts.truncate(base);
        result
    }

    fn parse_statement_block_inner(&mut self, base: usize) -> StmtList {
        if !self.expect_symbol('{') {
            return self.arena.alloc_stmt_list(&self.scratch_stmts[base..]);
        }

        let mut brace_depth: usize = 1;
        let max_iterations = (self.tokens.len() * MAX_ITERATIONS_PER_TOKEN)
            .min(ABSOLUTE_MAX_ITERATIONS);

        while !self.is_at_end() && brace_depth > 0 && self.iteration_count < max_iterations {
            self.skip_whitespace();

            if let TokenType::Symbol('}') = self.current().token_type {
                brace_depth -= 1;
                self.advance();
                if brace_depth == 0 {
                    break;
                }
                continue;
            }

            self.iteration_count += 1;
            let position_before = self.position;

                        if let Some(stmt) = self.parse_statement() {
                self.scratch_stmts.push(stmt);
            } else if self.operational_settings.error_handling_strategy
                == ErrorHandlingStrategy::Halt
            {
                break;
            }
            if position_before == self.position && !self.is_at_end() {
                if let TokenType::Symbol('}') = self.current().token_type {
                    brace_depth -= 1;
                    self.advance();
                    if brace_depth == 0 {
                        break;
                    }
                } else {
                    self.advance();
                }
            }
        }

        // Drain any remaining unmatched close braces at this depth
                if brace_depth > 0 && self.check_symbol('}') {
            self.advance();
        }
        self.arena.alloc_stmt_list(&self.scratch_stmts[base..])
    }

    // =============================================================================
    // Statement parsing
    // =============================================================================

    fn parse_statement(&mut self) -> Option<StmtId> {
        self.skip_whitespace();
        if self.is_at_end() {
            return None;
        }

        let token = self.current().clone();
        let stmt_pos = Position::from_token(&token);

        if let TokenType::Symbol('}') = token.token_type {
            return None;
        }

        // -- keyword-led statements -------------------------------------------
        if let TokenType::Keyword(kw) = &token.token_type {
            // kw: &&'static str, compare with *kw, no .as_str() needed
            if *kw == "return" {
                return self.parse_return_statement(stmt_pos);
            }
            if *kw == "if" {
                return self.parse_if_statement();
            }
            if *kw == "chk" {
                return self.parse_switch_statement();
            }
            if *kw == "log" {
                return self.parse_log_statement(stmt_pos);
            }
            if *kw == "let" {
                return Some(self.parse_variable_declaration(DeclarationType::Let, stmt_pos));
            }
            if *kw == "const" {
                return Some(self.parse_variable_declaration(DeclarationType::Const, stmt_pos));
            }

            // Contextually-allowed keyword used as a variable name
            if Keywords::can_be_identifier_in_context(kw, "QUICKFUNCS") {
                let var_name = kw.to_string(); // &&'static str -> String
                let saved = self.position;
                self.advance();
                self.skip_whitespace();

                match &self.current().token_type {
                    TokenType::Symbol('=') => {
                        self.advance();
                        self.skip_whitespace();
                        let expr = self.parse_expression(0);
                        self.skip_whitespace();
                        if self.check_symbol(';') { self.advance(); }
                        return Some(self.assign_stmt(&var_name, expr, stmt_pos));
                    }
                    TokenType::ArithmeticAssignOp(op) => {
                        let operator = op.to_string(); // &&'static str -> String
                        self.advance();
                        self.skip_whitespace();
                        let expr = self.parse_expression(0);
                        self.skip_whitespace();
                        if self.check_symbol(';') { self.advance(); }
                        return Some(self.arith_assign_stmt(&var_name, &operator, expr, stmt_pos));
                    }
                    _ => {
                        self.position = saved;
                    }
                }
            }
        }

        // -- identifier-led: "log" as identifier, assignment, arith-assign ----
        if let TokenType::Identifier(id) = &token.token_type {
            if id.eq_ignore_ascii_case("log") {
                return self.parse_log_statement(stmt_pos);
            }

            let var_name = id.clone();
            let saved = self.position;
            self.advance();
            self.skip_whitespace();

            match &self.current().token_type {
                TokenType::Symbol('=') => {
                    self.advance();
                    self.skip_whitespace();
                    let expr = self.parse_expression(0);
                    self.skip_whitespace();
                    if self.check_symbol(';') { self.advance(); }
                    return Some(self.assign_stmt(&var_name, expr, stmt_pos));
                }
                TokenType::ArithmeticAssignOp(op) => {
                    let operator = op.to_string(); // &&'static str -> String
                    self.advance();
                    self.skip_whitespace();
                    let expr = self.parse_expression(0);
                    self.skip_whitespace();
                    if self.check_symbol(';') { self.advance(); }
                    return Some(self.arith_assign_stmt(&var_name, &operator, expr, stmt_pos));
                }
                TokenType::BitwiseOp(op) if op.ends_with('=') => {
                    let operator = op.to_string(); // &&'static str -> String
                    self.advance();
                    self.skip_whitespace();
                    let expr = self.parse_expression(0);
                    self.skip_whitespace();
                    if self.check_symbol(';') { self.advance(); }
                    return Some(self.arith_assign_stmt(&var_name, &operator, expr, stmt_pos));
                }
                _ => {
                    self.position = saved;
                }
            }
        }

        // -- fallback: expression statement -----------------------------------
        let expr = self.parse_expression(0);
        self.skip_whitespace();
        if self.check_symbol(';') { self.advance(); }
        Some(self.arena.alloc_stmt(StmtNode::ExpressionStatement { expression: expr, position: stmt_pos }))
    }

    fn parse_return_statement(&mut self, pos: Position) -> Option<StmtId> {
        self.advance(); // consume 'return'
        self.skip_whitespace();

        let expr = if !self.check_symbol(';') && !self.check_symbol('}') {
            self.parse_expression(0)
        } else {
            self.lit(ValueNode::Null { position: pos }, pos)
        };

        self.skip_whitespace();
        if self.check_symbol(';') { self.advance(); }

        Some(self.arena.alloc_stmt(StmtNode::Return { value: expr, position: pos }))
    }

    fn parse_log_statement(&mut self, position: Position) -> Option<StmtId> {
        self.advance(); // consume 'log' (keyword or identifier)
        self.skip_whitespace();

        if !self.check_symbol(':') {
            let cur = self.current().clone();
            self.error_manager.add_parse_error(
                ParseErrorType::MissingToken,
                "Expected ':' after 'log'".to_string(),
                cur.line,
                cur.column,
                None,
                self.get_source_line(&cur),
            );
            return None;
        }
        self.advance();
        self.skip_whitespace();

        let expr = self.parse_expression(0);
        self.skip_whitespace();
        if self.check_symbol(';') { self.advance(); }

        Some(self.arena.alloc_stmt(StmtNode::Log { value: expr, position }))
    }

    /// Parse `let [mut] name[<type>] = expr` or `const name[<type>] = expr`.
    fn parse_variable_declaration(
        &mut self,
        decl_type: DeclarationType,
        start_pos: Position,
    ) -> StmtId {
        self.advance(); // consume 'let' / 'const'
        self.skip_whitespace();

        // 'mut' is only valid after 'let'
        let is_mutable = if decl_type == DeclarationType::Let {
            if let TokenType::Keyword(kw) = &self.current().token_type {
                if *kw == "mut" {
                    self.advance();
                    self.skip_whitespace();
                    true
                } else {
                    false
                }
            } else {
                false
            }
        } else {
            // Detect and reject `const mut`
            if let TokenType::Keyword(kw) = &self.current().token_type {
                if *kw == "mut" {
                    let cur = self.current().clone();
                    self.error_manager.add_parse_error(
                        ParseErrorType::InvalidOperation,
                        "'const' declarations cannot be mutable — use 'let mut' instead".to_string(),
                        cur.line,
                        cur.column,
                        Some("Replace 'const' with 'let mut'".to_string()),
                        self.get_source_line(&cur),
                    );
                    self.advance();
                    self.skip_whitespace();
                }
            }
            false
        };

        // Variable name
        let var_name = match &self.current().token_type {
            TokenType::Identifier(id) => {
                let name = id.to_string();
                self.advance();
                name
            }
            TokenType::Keyword(kw)
            if Keywords::can_be_identifier_in_context(kw, "QUICKFUNCS") =>
                {
                    let name = kw.to_string(); // &&'static str -> String
                    self.advance();
                    name
                }
            _ => {
                let cur = self.current().clone();
                self.error_manager.add_parse_error(
                    ParseErrorType::MissingToken,
                    format!(
                        "Expected variable name after '{}'",
                        if decl_type == DeclarationType::Let { "let" } else { "const" }
                    ),
                    cur.line,
                    cur.column,
                    None,
                    self.get_source_line(&cur),
                );
                // Error-recovery: emit a placeholder declaration so parsing continues.
                return self.null_expr_stmt(start_pos);
            }
        };

        self.skip_whitespace();

        let var_type = if self.check_symbol('<') { self.parse_type_annotation() } else { None };
        self.skip_whitespace();

        if !self.check_symbol('=') {
            let cur = self.current().clone();
            self.error_manager.add_parse_error(
                ParseErrorType::MissingToken,
                format!("Expected '=' after variable declaration '{}'", var_name),
                cur.line,
                cur.column,
                None,
                self.get_source_line(&cur),
            );
            return self.null_expr_stmt(start_pos);
        }

        self.advance();
        self.skip_whitespace();

        let init_expr = self.parse_expression(0);
        self.skip_whitespace();
        if self.check_symbol(';') { self.advance(); }

        {
            let variable_name = self.arena.alloc_str(&var_name);
            self.arena.alloc_stmt(StmtNode::VariableDeclaration {
                declaration_type: decl_type,
                is_mutable,
                variable_name,
                data_type: var_type,
                value: init_expr,
                position: start_pos,
            })
        }
    }

    // =============================================================================
    // Control flow, if / elif / else
    // =============================================================================

    fn parse_if_statement(&mut self) -> Option<StmtId> {
        let if_pos = Position::from_token(self.current());
        self.advance(); // consume 'if'

        if !self.expect_symbol(':') {
            return Some({ let condition = self.lit(ValueNode::Boolean { value: false, position: if_pos }, if_pos); let then_branch = self.arena.alloc_stmt_list(&[]); self.arena.alloc_stmt(StmtNode::If { condition, then_branch, else_branch: None, position: if_pos }) });
        }

        self.skip_whitespace();
        let condition = self.parse_expression(0);
        self.skip_whitespace();

        // Support single-line `if: cond then stmt`
        let is_single_line = if let TokenType::Keyword(kw) = &self.current().token_type {
            *kw == "then"
        } else {
            false
        };

        let then_branch = if is_single_line {
            self.advance(); // consume 'then'
            self.skip_whitespace();
            if let Some(stmt) = self.parse_statement() { self.arena.alloc_stmt_list(&[stmt]) } else { self.arena.alloc_stmt_list(&[]) }
        } else {
            if !self.check_symbol('{') {
                let cur = self.current().clone();
                self.error_manager.add_parse_error(
                    ParseErrorType::MissingToken,
                    "Expected '{' or 'then' after if condition".to_string(),
                    cur.line,
                    cur.column,
                    None,
                    self.get_source_line(&cur),
                );
                return Some({ let condition = condition; let then_branch = self.arena.alloc_stmt_list(&[]); self.arena.alloc_stmt(StmtNode::If { condition, then_branch, else_branch: None, position: if_pos }) });
            }
            self.parse_statement_block()
        };

        self.skip_whitespace();

        // Collect elif branches
        let mut elif_chain: Vec<(ExprId, StmtList, Position)> = Vec::new();

        loop {
            self.skip_whitespace();

            let is_elif = if let TokenType::Keyword(kw) = &self.current().token_type {
                *kw == "elif"
            } else {
                false
            };

            if !is_elif {
                break;
            }

            let elif_pos = Position::from_token(self.current());
            self.advance(); // consume 'elif'
            self.skip_whitespace();

            if !self.expect_symbol(':') {
                break;
            }
            self.skip_whitespace();

            let elif_cond = self.parse_expression(0);
            self.skip_whitespace();

            if !self.check_symbol('{') {
                let cur = self.current().clone();
                self.error_manager.add_parse_error(
                    ParseErrorType::MissingToken,
                    "Expected '{' after elif condition".to_string(),
                    cur.line,
                    cur.column,
                    None,
                    self.get_source_line(&cur),
                );
                break;
            }

            let elif_body = self.parse_statement_block();
            self.skip_whitespace();

            elif_chain.push((elif_cond, elif_body, elif_pos));
        }

        // Optional else branch
        let mut final_else: Option<StmtList> = None;

        let is_else = if let TokenType::Keyword(kw) = &self.current().token_type {
            *kw == "else"
        } else {
            false
        };

        if is_else {
            self.advance(); // consume 'else'
            self.skip_whitespace();

            if self.check_symbol('{') {
                // Multi-line else: else { ... }
                final_else = Some(self.parse_statement_block());
            } else {
                // --- KEY FIX: single-line else without braces ---
                // e.g.  else return -1;
                //       else result = -10;
                if let Some(stmt) = self.parse_statement() {
                    final_else = Some(self.arena.alloc_stmt_list(&[stmt]));
                }
            }
        }

        // Build elif → else chain from bottom up
        let mut current_else = final_else;
        for (condition, then_branch, position) in elif_chain.into_iter().rev() {
            let nested = self.arena.alloc_stmt(StmtNode::If {
                condition,
                then_branch,
                else_branch: current_else,
                position,
            });
            current_else = Some(self.arena.alloc_stmt_list(&[nested]));
        }

        Some(self.arena.alloc_stmt(StmtNode::If {
            condition,
            then_branch,
            else_branch: current_else,
            position: if_pos,
        }))
    }
    // =============================================================================
    // Control flow, switch / chk
    // =============================================================================

    fn parse_switch_statement(&mut self) -> Option<StmtId> {
        let switch_pos = Position::from_token(self.current());
        self.advance(); // consume 'chk'

        if !self.expect_symbol(':') {
            return Some({ let expression = self.lit(ValueNode::Null { position: switch_pos }, switch_pos); let cases = self.arena.alloc_case_list(&[]); self.arena.alloc_stmt(StmtNode::Switch { expression, cases, default_case: None, position: switch_pos }) });
        }

        self.skip_whitespace();
        let expr = self.parse_expression(0);
        self.skip_whitespace();

        if !self.expect_symbol('{') {
            return Some({ let expression = expr; let cases = self.arena.alloc_case_list(&[]); self.arena.alloc_stmt(StmtNode::Switch { expression, cases, default_case: None, position: switch_pos }) });
        }

        let mut cases: Vec<SwitchCaseNode> = Vec::new();
        let mut default_case: Option<SwitchCaseNode> = None;

        while !self.is_at_end() && !self.check_symbol('}') {
            self.skip_whitespace();
            if self.check_symbol('}') {
                break;
            }

            let case_pos = Position::from_token(self.current());

            if !self.match_arrow() {
                let cur = self.current().clone();
                self.error_manager.add_parse_error(
                    ParseErrorType::UnexpectedToken,
                    "Expected '->' to begin switch case".to_string(),
                    cur.line,
                    cur.column,
                    Some("Each case must start with '->'".to_string()),
                    self.get_source_line(&cur),
                );
                self.advance();
                continue;
            }

            self.skip_whitespace();

            // Check for `miss` (default case)
            let is_miss = if let TokenType::Keyword(kw) = &self.current().token_type {
                *kw == "miss" // &&'static str — direct comparison
            } else {
                false
            };

            if is_miss {
                self.advance(); // consume 'miss'
                self.skip_whitespace();
                let stmts = self.parse_case_body();
                let case_value = self.arena.alloc_value(ValueNode::Null { position: case_pos });
                default_case = Some(SwitchCaseNode { case_value, statements: stmts, position: case_pos });
            } else {
                let case_val = self.parse_value();
                self.skip_whitespace();
                let stmts = self.parse_case_body();
                cases.push(SwitchCaseNode { case_value: case_val, statements: stmts, position: case_pos });
            }

            self.skip_whitespace();
        }

        if !self.expect_symbol('}') {
            return Some({ let expression = expr; let cases = self.arena.alloc_case_list(&[]); self.arena.alloc_stmt(StmtNode::Switch { expression, cases, default_case: None, position: switch_pos }) });
        }

        {
            let cases = self.arena.alloc_case_list(&cases);
            let default_case = default_case.map(|case| self.arena.alloc_case(case));
            Some(self.arena.alloc_stmt(StmtNode::Switch {
                expression: expr,
                cases,
                default_case,
                position: switch_pos,
            }))
        }
    }

    fn parse_case_body(&mut self) -> StmtList {
        self.skip_whitespace();

        // `then` keyword, single statement
        let is_then = if let TokenType::Keyword(kw) = &self.current().token_type {
            *kw == "then" // &&'static str
        } else {
            false
        };

        if is_then {
            self.advance();
            self.skip_whitespace();
            return if let Some(stmt) = self.parse_statement() { self.arena.alloc_stmt_list(&[stmt]) } else { self.arena.alloc_stmt_list(&[]) };
        }

        // `=>` arrow, single statement
        if self.check_arrow() {
            self.advance();
            self.skip_whitespace();
            return if let Some(stmt) = self.parse_statement() { self.arena.alloc_stmt_list(&[stmt]) } else { self.arena.alloc_stmt_list(&[]) };
        }

        // block body
        if self.check_symbol('{') {
            return self.parse_statement_block();
        }

        let cur = self.current().clone();
        self.error_manager.add_parse_error(
            ParseErrorType::MissingToken,
            "Expected 'then', '=>', or '{' after switch case value".to_string(),
            cur.line,
            cur.column,
            None,
                        self.get_source_line(&cur),
        );
        self.arena.alloc_stmt_list(&[])
    }

    // =============================================================================
    // Pratt expression parser
    // =============================================================================

        /// Allocates a value node and wraps it in an expression node at `position`.
    fn lit(&mut self, node: ValueNode, position: Position) -> ExprId {
        let value = self.arena.alloc_value(node);
        self.arena.alloc_expr(ExprNode::Value { value, position })
    }

    /// A null value wrapped in an expression at `position`.
    fn null_expr(&mut self, position: Position) -> ExprId {
        self.lit(ValueNode::Null { position }, position)
    }

    /// An expression statement that holds a null, which the declaration parser returns after an
    /// error so that the caller still gets a statement.
    fn null_expr_stmt(&mut self, position: Position) -> StmtId {
        let expression = self.null_expr(position);
        self.arena.alloc_stmt(StmtNode::ExpressionStatement { expression, position })
    }

    fn assign_stmt(&mut self, variable: &str, value: ExprId, position: Position) -> StmtId {
        let variable = self.arena.alloc_str(variable);
        self.arena.alloc_stmt(StmtNode::Assignment { variable, value, position })
    }

    fn arith_assign_stmt(&mut self, variable: &str, operator: &str, value: ExprId, position: Position) -> StmtId {
        let variable = self.arena.alloc_str(variable);
        let operator = self.arena.alloc_str(operator);
        self.arena.alloc_stmt(StmtNode::ArithmeticAssignment { variable, operator, value, position })
    }

    fn parse_expression(&mut self, min_precedence: i32) -> ExprId {
        self.skip_whitespace();

        if self.is_at_end() {
            return self.lit(ValueNode::Null { position: Position::UNKNOWN }, Position::UNKNOWN);
        }

        // Ternary chains (a?b:a?b:a?b:...) and right-associative operator
        // chains both recurse here with real, linear call-stack depth --
        // unlike a long *left*-associative chain (1+1+1+1+...), where each
        // recursive call for the right-hand side returns immediately (its
        // own min_precedence check rejects the next same-precedence
        // operator), so the outer while loop absorbs the whole chain
        // iteratively without the stack ever growing. This guard only
        // trips on genuine depth, not on chain length -- verified that
        // distinction by hand-tracing both cases before adding this.
        //
        // Neither of those two paths touches a bracket/paren/function-call
        // at all, so they were completely unprotected by the guards
        // already added to parse_array_literal / parse_object_literal /
        // the '(' arm in parse_primary_base / parse_function_arguments --
        // this is the one chokepoint that actually covers everything,
        // those other guards are now redundant-but-harmless defense in depth.
        self.current_container_nesting_depth += 1;
        if self.current_container_nesting_depth > MAX_CONTAINER_NESTING_DEPTH {
            let cur = self.current().clone();
            self.error_manager.add_parse_error(
                ParseErrorType::UnexpectedToken,
                format!(
                    "Maximum nesting depth ({}) exceeded. Consider flattening this expression.",
                    MAX_CONTAINER_NESTING_DEPTH
                ),
                cur.line, cur.column, None,
                self.get_source_line(&cur),
            );
            self.current_container_nesting_depth -= 1;
            return self.lit(ValueNode::Null { position: Position::UNKNOWN }, Position::UNKNOWN);
        }

        let mut left = self.parse_unary_or_primary();
        self.skip_whitespace();

        while !self.is_at_end() {
            let current_token = self.current().clone();

            // Ternary operator
            if let TokenType::Symbol('?') = current_token.token_type {
                let ternary_prec = 2;
                if ternary_prec < min_precedence {
                    break;
                }

                let ternary_pos = Position::from_token(&current_token);
                self.advance();
                self.skip_whitespace();

                let true_branch = self.parse_expression(2);
                self.skip_whitespace();

                if !self.check_symbol(':') {
                    let cur = self.current().clone();
                    self.error_manager.add_parse_error(
                        ParseErrorType::MissingToken,
                        "Expected ':' in ternary expression".to_string(),
                        cur.line,
                        cur.column,
                        None,
                        self.get_source_line(&cur),
                    );
                    self.current_container_nesting_depth -= 1;
                    return left;
                }

                self.advance();
                self.skip_whitespace();

                let false_branch = self.parse_expression(2);

                left = self.arena.alloc_expr(ExprNode::Conditional {
                    condition: left,
                    true_value: true_branch,
                    false_value: false_branch,
                    position: ternary_pos,
                });
                self.skip_whitespace();
                continue;
            }

            let (op, prec, right_assoc) = match self.try_get_operator_precedence(&current_token) {
                Some(info) => info,
                None => break,
            };

            if prec < min_precedence {
                break;
            }

            let op_pos = Position::from_token(&current_token);
            self.advance();
            self.skip_whitespace();

            let next_min = if right_assoc { prec } else { prec + 1 };
            let right = self.parse_expression(next_min);

            left = self.create_binary_expression(left, &op, right, op_pos);
            self.skip_whitespace();
        }

        self.current_container_nesting_depth -= 1;
        left
    }

    fn try_get_operator_precedence(&self, token: &Token) -> Option<(String, i32, bool)> {
        match &token.token_type {
            // All of these are now &&'static str, use directly
            TokenType::ArithmeticOp(op) => {
                OPERATOR_PRECEDENCE.get(op as &str).map(|&(prec, ra)| (op.to_string(), prec, ra))
            }
            TokenType::BitwiseOp(op) => {
                // Bitwise-assign (e.g. "&=") and the null-coalesce "~?" are not binary ops here
                if op.ends_with('=') || *op == "~?" {
                    return None;
                }
                OPERATOR_PRECEDENCE.get(op as &str).map(|&(prec, ra)| (op.to_string(), prec, ra))
            }
            TokenType::ComparisonOp(op) => {
                OPERATOR_PRECEDENCE.get(op as &str).map(|&(prec, ra)| (op.to_string(), prec, ra))
            }
            TokenType::LogicalOp(op) => {
                OPERATOR_PRECEDENCE.get(op as &str).map(|&(prec, ra)| (op.to_string(), prec, ra))
            }
            TokenType::Symbol(sym) => {
                let s = sym.to_string();
                OPERATOR_PRECEDENCE.get(s.as_str()).map(|&(prec, ra)| (s, prec, ra))
            }
            TokenType::Keyword(kw) => {
                // kw: &&'static str, lowercase is already the canonical form for "and"/"or"
                let lower = kw.to_lowercase();
                OPERATOR_PRECEDENCE.get(lower.as_str()).map(|&(prec, ra)| (lower, prec, ra))
            }
            _ => None,
        }
    }

        fn create_binary_expression(
        &mut self,
        left: ExprId,
        op: &str,
        right: ExprId,
        position: Position,
    ) -> ExprId {
        match op {
            "+" | "-" | "*" | "/" | "%" | "**" | "%%" | "%&" | "&%" => { let operator = self.arena.alloc_str(op); self.arena.alloc_expr(ExprNode::ArithmeticOp { left, operator, right, position }) },
            ">" | "<" | ">=" | "<=" | "==" | "!=" => { let operator = self.arena.alloc_str(op); self.arena.alloc_expr(ExprNode::ComparisonOp { left, operator, right, position }) },
            "&&" | "||" | "and" | "or" => { let operator = self.arena.alloc_str(op); self.arena.alloc_expr(ExprNode::LogicalOp { left, operator, right, position }) },
            "&" | "|" | "^" | "<<" | ">>" => { let operator = self.arena.alloc_str(op); self.arena.alloc_expr(ExprNode::BitwiseOp { left, operator, right, position }) },
            _ => { let operator = self.arena.alloc_str(op); self.arena.alloc_expr(ExprNode::ArithmeticOp { left, operator, right, position }) },
        }
    }

    // =============================================================================
    // Unary / primary dispatch
    // =============================================================================

  fn parse_unary_or_primary(&mut self) -> ExprId {
    self.skip_whitespace();
    if self.is_at_end() {
        return self.lit(ValueNode::Null { position: Position::UNKNOWN }, Position::UNKNOWN);
    }

    let token = self.current().clone();
    let unary_pos = Position::from_token(&token);

    // ── Handle '++' and '--' as double unary ───────────────────────────────
    // FIX: Recursively call parse_unary_or_primary() so that:
    //   `++a.method()` → `++(a.method())`  not  `(++a).method()`
    //   `--arr[0]`     → `--(arr[0])`      not  `(--arr)[0]`
    // Old code called parse_primary_base() then apply_postfix_operations()
    // on the outer UnaryOp, which was the root of all these bugs.
    if let TokenType::ArithmeticOp(op) = &token.token_type {
        if *op == "--" || *op == "++" {
            let single: &str = if *op == "--" { "-" } else { "+" };
            self.advance();
            self.skip_whitespace();
            // Recursive, also handles `++++a`, `----a`, etc.
            let inner = self.parse_unary_or_primary();
            let operator = self.arena.alloc_str(single);
            let inner_unary = self.arena.alloc_expr(ExprNode::UnaryOp {
                operator,
                operand:  inner,
                position: unary_pos,
            });
            // Do NOT call apply_postfix_operations on the UnaryOp result.
            let operator = self.arena.alloc_str(single);
            return self.arena.alloc_expr(ExprNode::UnaryOp {
                operator,
                operand:  inner_unary,
                position: unary_pos,
            });
        }
    }

    // ── Standard single-char unary detection ──────────────────────────────
    let unary_op: Option<String> = match &token.token_type {
        TokenType::Symbol('!')                                    => Some("!".to_string()),
        TokenType::Symbol('-')                                    => Some("-".to_string()),
        TokenType::Symbol('+')                                    => Some("+".to_string()),
        TokenType::ArithmeticOp(op) if *op == "+" || *op == "-"  => Some(op.to_string()),
        TokenType::Keyword(kw) if *kw == "not"                   => Some("not".to_string()),
        TokenType::BitwiseOp(op) if *op == "~?"                  => Some("~?".to_string()),
        _ => None,
    };

    if let Some(op) = unary_op {
        self.advance();
        self.skip_whitespace();

        // FIX: Recursive call handles ALL of the following correctly:
        //
        //   !a.contains("x")   → UnaryOp("!", QualifiedIdentifier{a.contains, args})
        //                         Was: InstanceMethodCall { instance: UnaryOp("!", a), "contains" }
        //                         → "Logical NOT requires bool, got String"
        //                         → "Type 'Bool' has no instance method 'contains'"
        //
        //   -a[0]              → UnaryOp("-", IndexAccess(a, 0))
        //                         Was: IndexAccess(UnaryOp("-", a), 0)
        //
        //   not x.isEmpty()    → UnaryOp("not", QualifiedIdentifier{x.isEmpty, []})
        //                         Was: InstanceMethodCall { instance: UnaryOp("not", x), "isEmpty" }
        //
        //   !!a.b()            → UnaryOp("!", UnaryOp("!", QualifiedIdentifier{a.b, []}))
        //                         Was: broken (second ! consumed by parse_primary_base's _ arm)
        //
        // The recursive call either detects another unary op (and recurses again)
        // or falls through to parse_primary_with_postfix() which correctly applies
        // postfix operations to the primary before returning.
        let operand = self.parse_unary_or_primary();
        let operator = self.arena.alloc_str(&op);
        return self.arena.alloc_expr(ExprNode::UnaryOp {
            operator,
            operand:  operand,
            position: unary_pos,
        });
        // NOTE: The old `return self.apply_postfix_operations(unary_expr)` was the bug.
        // Postfix operations must bind to the primary, not to the UnaryOp.
    }

    self.parse_primary_with_postfix()
}

    // =============================================================================
    // Postfix: dot-access, index-access, building QualifiedIdentifier chains
    // =============================================================================

    fn apply_postfix_operations(&mut self, mut expr: ExprId) -> ExprId {
    // Collect initial identifier part for chain detection
    let first = *self.arena.expr(expr);
    let mut parts: Vec<String> = match first {
        ExprNode::Identifier { name, .. } => vec![self.arena.text(name).to_string()],
        _ => Vec::new(),
    };

    loop {
        self.skip_whitespace();

        match self.current().token_type {
            TokenType::Symbol('.') => {
                let dot_pos = Position::from_token(self.current());
                self.advance();
                self.skip_whitespace();

                let member_opt: Option<String> = match &self.current().token_type {
                    TokenType::Identifier(id) => {
                        let name = id.to_string();
                        self.advance();
                        Some(name)
                    }
                    TokenType::Keyword(kw)
                    if Keywords::can_be_identifier_in_context(kw, "QUICKFUNCS") =>
                        {
                            let name = kw.to_string();
                            self.advance();
                            Some(name)
                        }
                    _ => {
                        let cur = self.current().clone();
                        self.error_manager.add_parse_error(
                            ParseErrorType::UnexpectedToken,
                            "Expected identifier after '.'".to_string(),
                            cur.line,
                            cur.column,
                            None,
                            self.get_source_line(&cur),
                        );
                        None
                    }
                };

                if let Some(member) = member_opt {
                    if !parts.is_empty() {
                        parts.push(member);
                    } else {
                        let property = self.arena.alloc_str(&member);
                        expr = self.arena.alloc_expr(ExprNode::PropertyAccess {
                            object: expr,
                            property,
                            position: dot_pos,
                        });
                    }
                } else {
                    break;
                }
            }

            TokenType::Symbol('[') => {
                let bracket_pos = Position::from_token(self.current());
                self.advance();
                self.skip_whitespace();
                let index_expr = self.parse_expression(0);
                self.skip_whitespace();
                if !self.expect_symbol(']') { break; }

                // Flush any accumulated parts first
                if parts.len() >= 2 {
                    let pos = self.arena.expr(expr).position();
                    let parts_list = self.arena.alloc_str_list(&std::mem::take(&mut parts));
                    expr = self.arena.alloc_expr(ExprNode::QualifiedIdentifier {
                        parts: parts_list,
                        arguments: None,
                        position: pos,
                    });
                } else {
                    parts.clear();
                }

                expr = self.arena.alloc_expr(ExprNode::IndexAccess {
                    object: expr,
                    index: index_expr,
                    position: bracket_pos,
                });
            }

            // --- KEY FIX: was `return`, now `continue` so the chain keeps going ---
            TokenType::Symbol('(') if !parts.is_empty() => {
                // Dotted chain call: obj.method() or Math.round() or input.trim()
                // Flush parts into a QualifiedIdentifier, then continue the loop
                // so subsequent `.method()` calls are parsed as InstanceMethodCalls.
                let pos = self.arena.expr(expr).position();
                let args = self.parse_function_arguments();
                let parts_list = self.arena.alloc_str_list(&std::mem::take(&mut parts));
                expr = self.arena.alloc_expr(ExprNode::QualifiedIdentifier {
                    parts: parts_list,
                    arguments: Some(args),
                    position: pos,
                });
                // parts is now empty; the next '.' will enter the PropertyAccess branch
            }

            // --- NEW ARM: handles '(' when parts is empty (chained call after first) ---
            TokenType::Symbol('(') => {
                // parts.is_empty(), this is a call directly following a PropertyAccess
                // or IndexAccess.  Match the specific forms we know how to lower.
                let tmp = expr;
                let tmp_node = *self.arena.expr(tmp);
                match tmp_node {
                    ExprNode::PropertyAccess { object, property, position: prop_pos } => {
                        let args = self.parse_function_arguments();
                        expr = self.arena.alloc_expr(ExprNode::InstanceMethodCall {
                            instance: object,
                            method_name: property,
                            arguments: args,
                            position: prop_pos,
                        });
                        // Continue the loop, further chaining may follow
                    }

                    // FIX: lambda call through index access, arr[0](args), ops[i](x).
                    // Previously this fell to `other => break` which silently dropped
                    // the call, leaving `arr[0]` (the lambda key string) as the result
                    // instead of invoking the lambda.
                    // We use the sentinel method name "__call__" so that
                    // evaluate_instance_method_call knows to do lambda dispatch on
                    // whatever the index access evaluates to.
                    ExprNode::IndexAccess { object, index, position: idx_pos } => {
                        let args = self.parse_function_arguments();
                        let instance = self.arena.alloc_expr(ExprNode::IndexAccess {
                            object,
                            index,
                            position: idx_pos,
                        });
                        let method_name = self.arena.alloc_str("__call__");
                        expr = self.arena.alloc_expr(ExprNode::InstanceMethodCall {
                            instance,
                            method_name,
                            arguments: args,
                            position: idx_pos,
                        });
                        // Continue the loop, further chaining may follow
                    }

                    _ => {
                        // Not a form we can call, restore and stop.
                        expr = tmp;
                        break;
                    }
                }
            }

            _ => break,
        }
    }

    // Flush remaining chain
    if parts.len() >= 2 {
        let pos = self.arena.expr(expr).position();
        self.skip_whitespace();
        let parts_list = self.arena.alloc_str_list(&parts);
        if self.check_symbol('(') {
            let args = self.parse_function_arguments();
            return self.arena.alloc_expr(ExprNode::QualifiedIdentifier {
                parts: parts_list,
                arguments: Some(args),
                position: pos,
            });
        }
        return self.arena.alloc_expr(ExprNode::QualifiedIdentifier {
            parts: parts_list,
            arguments: None,
            position: pos,
        });
    }

    expr
                            }

    fn parse_primary_with_postfix(&mut self) -> ExprId {
        let expr = self.parse_primary_base();
        self.apply_postfix_operations(expr)
    }

    // =============================================================================
    // Primary expressions
    // =============================================================================

    fn parse_primary_base(&mut self) -> ExprId {
        self.skip_whitespace();
        if self.is_at_end() {
            return self.lit(ValueNode::Null { position: Position::UNKNOWN }, Position::UNKNOWN);
        }

        let token = self.current().clone();
        let tok_pos = Position::from_token(&token);

        match &token.token_type {
            TokenType::Integer(i) => {
                let val = *i;
                self.advance();
                self.lit(ValueNode::Integer { value: val, position: tok_pos }, tok_pos)
            }
            TokenType::Long(l) => {
                let val = *l;
                self.advance();
                self.lit(ValueNode::Long { value: val, position: tok_pos }, tok_pos)
            }
            TokenType::Float(f) => {
                let val = *f;
                self.advance();
                self.lit(ValueNode::Float { value: val, position: tok_pos }, tok_pos)
            }
            TokenType::Double(d) => {
                let val = *d;
                self.advance();
                self.lit(ValueNode::Double { value: val, position: tok_pos }, tok_pos)
            }
            // FIX: scientific notation (1.0e-9, 6.02e23, etc.) was falling to _ => Null
            TokenType::ScientificNotation(sn) => {
                let val = *sn;
                self.advance();
                self.lit(ValueNode::ScientificNotation { value: val, position: tok_pos }, tok_pos)
            }
            TokenType::String(s) => {
                let val = s.to_string();
                self.advance();
                { let value = self.arena.alloc_str(&val); self.lit(ValueNode::String { value, position: tok_pos }, tok_pos) }
            }
            // FIX: single-quoted strings were also unhandled
            TokenType::StringSingle(s) => {
                let val = s.to_string();
                self.advance();
                { let value = self.arena.alloc_str(&val); self.lit(ValueNode::String { value, position: tok_pos }, tok_pos) }
            }
            TokenType::InterpolatedString(template) => {
                let raw = template.to_string();
                self.advance();
                let (tpl, exprs) = self.parse_interpolated_string_content(&raw, tok_pos);
                {
                    let template = self.arena.alloc_str(&tpl);
                    let expressions = self.arena.alloc_expr_list(&exprs);
                    self.lit(ValueNode::InterpolatedString { template, expressions, position: tok_pos }, tok_pos)
                }
            }
            TokenType::Bool(b) => {
                let val = *b;
                self.advance();
                self.lit(ValueNode::Boolean { value: val, position: tok_pos }, tok_pos)
            }
            TokenType::Keyword(kw) if *kw == "null" => {
                self.advance();
                self.lit(ValueNode::Null { position: tok_pos }, tok_pos)
            }
            // FIX: hex colors, dates, timestamps were all falling to _ => Null
            TokenType::HexColor(hc) => {
                let val = hc.clone();
                self.advance();
                { let value = self.arena.alloc_str(&val); self.lit(ValueNode::HexColor { value, position: tok_pos }, tok_pos) }
            }
            TokenType::Date(d) => {
                let val = d.clone();
                self.advance();
                { let value = self.arena.alloc_str(&val); self.lit(ValueNode::Date { value, position: tok_pos }, tok_pos) }
            }
            TokenType::Timestamp(ts) => {
                let val = ts.clone();
                self.advance();
                { let value = self.arena.alloc_str(&val); self.lit(ValueNode::Timestamp { value, position: tok_pos }, tok_pos) }
            }
            TokenType::Identifier(id) => {
                let name = id.to_string();
                self.advance();
                self.skip_whitespace();
                if self.check_symbol('(') {
                    let args = self.parse_function_arguments();
                    let name = self.arena.alloc_str(&name);
                    return self.arena.alloc_expr(ExprNode::QuickFuncCall {
                        name,
                        arguments: args,
                        position: tok_pos,
                    });
                }
                { let name = self.arena.alloc_str(&name); self.arena.alloc_expr(ExprNode::Identifier { name, position: tok_pos }) }
            }
            TokenType::Symbol('(') => {
                let saved = self.position;
                if self.is_lambda_expression() {
                    return self.parse_lambda_expression();
                }
                self.position = saved;
                self.advance();
                self.skip_whitespace();

                self.current_container_nesting_depth += 1;
                if self.current_container_nesting_depth > MAX_CONTAINER_NESTING_DEPTH {
                    let cur = self.current().clone();
                    self.error_manager.add_parse_error(
                        ParseErrorType::UnexpectedToken,
                        format!(
                            "Maximum nesting depth ({}) exceeded. Consider flattening this expression.",
                            MAX_CONTAINER_NESTING_DEPTH
                        ),
                        cur.line, cur.column, None,
                        self.get_source_line(&cur),
                    );
                    self.current_container_nesting_depth -= 1;
                    return self.lit(ValueNode::Null { position: tok_pos }, tok_pos);
                }

                let inner = self.parse_expression(0);
                self.current_container_nesting_depth -= 1;

                self.skip_whitespace();
                if !self.expect_symbol(')') {
                    return self.lit(ValueNode::Null { position: tok_pos }, tok_pos);
                }
                self.arena.alloc_expr(ExprNode::Parenthesized {
                    expression: inner,
                    position: tok_pos,
                })
            }
            TokenType::Symbol('[') => {
                let arr = self.parse_array_literal();
                self.arena.alloc_expr(ExprNode::Value { value: arr, position: tok_pos })
            }
            TokenType::Symbol('{') => {
                let obj = self.parse_object_literal();
                self.arena.alloc_expr(ExprNode::Value { value: obj, position: tok_pos })
            }
            TokenType::TupleConstructor(_) => self.parse_tuple_constructor(),
            TokenType::BlobConstructor(_)  => self.parse_blob_constructor(),
            TokenType::RegexConstructor(_) => self.parse_regex_constructor(),
            _ => {
                if self.debug_config.is_verbose {
                    self.error_manager.log_debug_with(|| format!(
                        "QuickFunctions: unexpected primary token {}",
                        token.get_token_value()
                    ));
                }
                self.advance();
                self.lit(ValueNode::Null { position: tok_pos }, tok_pos)
            }
        }
    }

    // =============================================================================
    // Value / literal parsing
    // =============================================================================

    fn parse_value(&mut self) -> ValueId {
        self.skip_whitespace();
        if self.is_at_end() {
            return self.arena.alloc_value(ValueNode::Null { position: Position::UNKNOWN });
        }

        let token = self.current().clone();
        let val_pos = Position::from_token(&token);

        match &token.token_type {
            TokenType::Integer(i) => {
                let v = *i;
                self.advance();
                self.arena.alloc_value(ValueNode::Integer { value: v, position: val_pos })
            }
            TokenType::Long(i) => {
                let v = *i;
                self.advance();
                self.arena.alloc_value(ValueNode::Long { value: v, position: val_pos })
            }
            TokenType::Float(f) => {
                let v = *f;
                self.advance();
                self.arena.alloc_value(ValueNode::Float { value: v, position: val_pos })
            }
            TokenType::Double(d) => {
                let v = *d;
                self.advance();
                self.arena.alloc_value(ValueNode::Double { value: v, position: val_pos })
            }
            TokenType::ScientificNotation(sn) => {
                let v = *sn;
                self.advance();
                self.arena.alloc_value(ValueNode::ScientificNotation { value: v, position: val_pos })
            }
            TokenType::String(s) => {
                let v = s.to_string();
                self.advance();
                { let value = self.arena.alloc_str(&v); self.arena.alloc_value(ValueNode::String { value, position: val_pos }) }
            }
            TokenType::StringSingle(s) => {
                let v = s.to_string();
                self.advance();
                { let value = self.arena.alloc_str(&v); self.arena.alloc_value(ValueNode::String { value, position: val_pos }) }
            }
            TokenType::Bool(b) => {
                let v = *b;
                self.advance();
                self.arena.alloc_value(ValueNode::Boolean { value: v, position: val_pos })
            }
            TokenType::Keyword(kw) if *kw == "null" => {
                self.advance();
                self.arena.alloc_value(ValueNode::Null { position: val_pos })
            }
            // --- KEY FIX: read the full dotted path so `Priority.Low` becomes
            //     Identifier("Priority.Low"), which the resolver then converts to
            //     EnumValue { enum_name: "Priority", value: "Low" }. ---
            TokenType::Identifier(id) => {
                let first = id.to_string();
                self.advance();

                if self.check_symbol('.') {
                    // Dotted qualified identifier, collect all segments
                    let mut segments = vec![first];
                    while self.check_symbol('.') {
                        self.advance(); // consume '.'
                        match self.current().token_type.clone() {
                            TokenType::Identifier(next) => {
                                segments.push(next.into_string());
                                self.advance();
                            }
                            TokenType::Keyword(kw)
                            if Keywords::can_be_identifier_in_context(kw, "QUICKFUNCS") =>
                                {
                                    segments.push(kw.to_string());
                                    self.advance();
                                }
                            _ => break,
                        }
                    }
                    // Store as a dotted string; the resolver splits it into EnumValue
                    { let value = self.arena.alloc_str(&segments.join(".")); self.arena.alloc_value(ValueNode::Identifier { value, position: val_pos }) }
                } else {
                    { let value = self.arena.alloc_str(&first); self.arena.alloc_value(ValueNode::Identifier { value, position: val_pos }) }
                }
            }
            TokenType::Symbol('[') => self.parse_array_literal(),
            TokenType::Symbol('{') => self.parse_object_literal(),
            TokenType::HexColor(hc) => {
                let v = hc.clone();
                self.advance();
                { let value = self.arena.alloc_str(&v); self.arena.alloc_value(ValueNode::HexColor { value, position: val_pos }) }
            }
            TokenType::Date(d) => {
                let v = d.clone();
                self.advance();
                { let value = self.arena.alloc_str(&v); self.arena.alloc_value(ValueNode::Date { value, position: val_pos }) }
            }
            TokenType::Timestamp(t) => {
                let v = t.clone();
                self.advance();
                { let value = self.arena.alloc_str(&v); self.arena.alloc_value(ValueNode::Timestamp { value, position: val_pos }) }
            }
            TokenType::InterpolatedString(template) => {
                let raw = template.to_string();
                self.advance();
                let (tpl, exprs) = self.parse_interpolated_string_content(&raw, val_pos);
                {
                    let template = self.arena.alloc_str(&tpl);
                    let expressions = self.arena.alloc_expr_list(&exprs);
                    self.arena.alloc_value(ValueNode::InterpolatedString { template, expressions, position: val_pos })
                }
            }
            _ => {
                let v = token.get_token_value();
                self.advance();
                { let value = self.arena.alloc_str(&v); self.arena.alloc_value(ValueNode::Identifier { value, position: val_pos }) }
            }
        }
    }
    fn parse_array_literal(&mut self) -> ValueId {
        let base = self.scratch_values.len();
        let result = self.parse_array_literal_inner(base);
        self.scratch_values.truncate(base);
        result
    }

    fn parse_array_literal_inner(&mut self, base: usize) -> ValueId {
        let arr_pos = Position::from_token(self.current());

        self.current_container_nesting_depth += 1;
        if self.current_container_nesting_depth > MAX_CONTAINER_NESTING_DEPTH {
            let cur = self.current().clone();
            self.error_manager.add_parse_error(
                ParseErrorType::UnexpectedToken,
                format!(
                    "Maximum nesting depth ({}) exceeded. Consider flattening your data structure.",
                    MAX_CONTAINER_NESTING_DEPTH
                ),
                cur.line, cur.column, None,
                self.get_source_line(&cur),
            );
            self.current_container_nesting_depth -= 1;
            let values = self.arena.alloc_value_list(&[]);
            return self.arena.alloc_value(ValueNode::Array { values, position: arr_pos });
        }

        if !self.expect_symbol('[') {
            self.current_container_nesting_depth -= 1;
            let values = self.arena.alloc_value_list(&[]);
            return self.arena.alloc_value(ValueNode::Array { values, position: arr_pos });
        }

        

        while !self.is_at_end() && !self.check_symbol(']') {
            self.skip_whitespace();
            if self.check_symbol(']') { break; }

            let expr = self.parse_expression(0);
            let expr_node = *self.arena.expr(expr);
            let item = match expr_node {
                ExprNode::Value { value, .. } => value,
                _ => {
                    let position = Position::from_token(self.current());
                    self.arena.alloc_value(ValueNode::Expression { expr, position })
                }
            };
            self.scratch_values.push(item);
            self.skip_whitespace();

            if self.check_symbol(',') {
                self.advance();
            } else {
                break;
            }
        }

        if self.check_symbol(']') { self.advance(); }

        self.current_container_nesting_depth -= 1;
        {
            let values = self.arena.alloc_value_list(&self.scratch_values[base..]);
            self.arena.alloc_value(ValueNode::Array { values, position: arr_pos })
        }
    }

    fn parse_object_literal(&mut self) -> ValueId {
        let base = self.scratch_props.len();
        let result = self.parse_object_literal_inner(base);
        self.scratch_props.truncate(base);
        result
    }

    fn parse_object_literal_inner(&mut self, base: usize) -> ValueId {
    let obj_pos = Position::from_token(self.current());

    self.current_container_nesting_depth += 1;
    if self.current_container_nesting_depth > MAX_CONTAINER_NESTING_DEPTH {
        let cur = self.current().clone();
        self.error_manager.add_parse_error(
            ParseErrorType::UnexpectedToken,
            format!(
                "Maximum nesting depth ({}) exceeded. Consider flattening your data structure.",
                MAX_CONTAINER_NESTING_DEPTH
            ),
            cur.line, cur.column, None,
            self.get_source_line(&cur),
        );
        self.current_container_nesting_depth -= 1;
        let properties = self.arena.alloc_prop_list(&[]);
        return self.arena.alloc_value(ValueNode::Object { properties, position: obj_pos });
    }

    if !self.expect_symbol('{') {
        self.current_container_nesting_depth -= 1;
        let properties = self.arena.alloc_prop_list(&[]);
        return self.arena.alloc_value(ValueNode::Object { properties, position: obj_pos });
    }

    

    while !self.is_at_end() && !self.check_symbol('}') {
        self.skip_whitespace();
        if self.check_symbol('}') { break; }

        let prop_pos = Position::from_token(self.current());

        // Property name: identifier, contextual keyword, or quoted string
        let prop_name_opt: Option<String> = match &self.current().token_type {
            TokenType::Identifier(id) => {
                let name = id.to_string(); self.advance(); Some(name)
            }
            TokenType::Keyword(kw)
            if Keywords::can_be_identifier_in_context(kw, "QUICKFUNCS") =>
                {
                    let name = kw.to_string(); self.advance(); Some(name)
                }
            TokenType::String(s) => {
                let name = s.to_string(); self.advance(); Some(name)
            }
            _ => {
                let cur = self.current().clone();
                self.error_manager.add_parse_error(
                    ParseErrorType::UnexpectedToken,
                    format!("Expected property name, found {}", cur.get_token_value()),
                    cur.line, cur.column, None,
                    self.get_source_line(&cur),
                );
                self.advance();
                None
            }
        };

        let prop_name = match prop_name_opt {
            Some(n) => n,
            None => continue,
        };

        self.skip_whitespace();

        // Parse and discard optional type annotation.
        // ObjectProperty has no data_type field; the annotation is consumed here
        // so that `key<type>=value` sequences (no space before `=`) do not
        // confuse the separator check below.  If the annotation ends with a
        // fused `>=` or `>>=` token, `pending_equal` is set automatically by
        // `parse_type_annotation` / `match_and_consume_closing_angle`.
        if self.check_symbol('<') {
            let _ = self.parse_type_annotation();
            self.skip_whitespace();
        }

        // Consume the separator, '=' or ':' (both accepted in object literals).
        // If the type annotation parser consumed a fused `>=` or `>>=` token, the
        // '=' is already signalled via pending_equal and must not be consumed again.
        if self.pending_equal {
            self.pending_equal = false;
        } else if self.check_symbol(':') || self.check_symbol('=') {
            self.advance();
        } else {
            let cur = self.current().clone();
            self.error_manager.add_parse_error(
                ParseErrorType::MissingToken,
                format!("Expected ':' or '=' after property '{}'", prop_name),
                cur.line, cur.column, None,
                self.get_source_line(&cur),
            );
            // Recover: skip to next comma, newline separator, or closing brace.
            while !self.is_at_end() && !self.check_symbol(',') && !self.check_symbol('}') {
                self.advance();
            }
            continue;
        }
        self.skip_whitespace();

        let val_expr = self.parse_expression(0);
        let prop_value = self.convert_expression_to_value(val_expr);

        let key = self.arena.alloc_str(&prop_name);
        self.scratch_props.push(ObjectPropNode { key, value: prop_value, position: prop_pos });
        self.skip_whitespace();

        // Comma is optional, newline-separated properties are valid DixScript.
        if self.check_symbol(',') {
            self.advance();
            self.skip_whitespace();
            // Trailing comma before closing brace is fine
            if self.check_symbol('}') { break; }
        }
        // No else-error here, absence of comma is not an error in DixScript
    }

    if self.check_symbol('}') { self.advance(); }

    self.current_container_nesting_depth -= 1;
    {
        let properties = self.arena.alloc_prop_list(&self.scratch_props[base..]);
        self.arena.alloc_value(ValueNode::Object { properties, position: obj_pos })
    }
}
    fn parse_tuple_constructor(&mut self) -> ExprId {
        let base = self.scratch_values.len();
        let result = self.parse_tuple_constructor_inner(base);
        self.scratch_values.truncate(base);
        result
    }

    fn parse_tuple_constructor_inner(&mut self, base: usize) -> ExprId {
        let pos = Position::from_token(self.current());
        self.advance();
        self.skip_whitespace();

        if !self.expect_symbol('(') {
            return self.lit(ValueNode::Null { position: pos }, pos);
        }

        

        while !self.is_at_end() && !self.check_symbol(')') {
            self.skip_whitespace();
            if self.check_symbol(')') { break; }
            let expr = self.parse_expression(0);
            let position = Position::from_token(self.current());
            let arg = self.arena.alloc_value(ValueNode::Expression { expr, position });
            self.scratch_values.push(arg);
            self.skip_whitespace();
            if self.check_symbol(',') { self.advance(); } else { break; }
        }

        if !self.expect_symbol(')') {
            return self.lit(ValueNode::Null { position: pos }, pos);
        }

        {
            let prefix = self.arena.alloc_str("t");
            let arguments = self.arena.alloc_value_list(&self.scratch_values[base..]);
            self.lit(ValueNode::PrefixedConstructor { prefix, arguments, position: pos }, pos)
        }
    }

fn parse_blob_constructor(&mut self) -> ExprId {
        let pos = Position::from_token(self.current());
        self.advance(); // consume BlobConstructor token
        self.skip_whitespace();

        if !self.expect_symbol('(') {
            return self.lit(ValueNode::Null { position: pos }, pos);
        }

        self.skip_whitespace();

        // Parse the actual data expression instead of hard-coding a placeholder.
        let data_expr = if self.check_symbol(')') {
            // Empty blob
            { let value = self.arena.alloc_str(&String::new()); self.arena.alloc_value(ValueNode::String { value, position: pos }) }
        } else {
            let expr = self.parse_expression(0);
            self.skip_whitespace();
            self.convert_expression_to_value(expr)
        };

        if !self.expect_symbol(')') {
            return self.lit(ValueNode::Null { position: pos }, pos);
        }

        {
            let prefix = self.arena.alloc_str("b");
            let arguments = self.arena.alloc_value_list(&[data_expr]);
            self.lit(ValueNode::PrefixedConstructor { prefix, arguments, position: pos }, pos)
        }
    }

    fn parse_regex_constructor(&mut self) -> ExprId {
        let pos = Position::from_token(self.current());
        self.advance();
        self.skip_whitespace();

        if !self.expect_symbol('(') {
            return self.lit(ValueNode::Null { position: pos }, pos);
        }

        let _pattern = self.parse_expression(0);
        self.skip_whitespace();

        if !self.expect_symbol(')') {
            return self.lit(ValueNode::Null { position: pos }, pos);
        }

        {
            let prefix = self.arena.alloc_str("r");
            let pattern_text = self.arena.alloc_str("regex_pattern");
            let pattern = self.arena.alloc_value(ValueNode::String { value: pattern_text, position: pos });
            let arguments = self.arena.alloc_value_list(&[pattern]);
            self.lit(ValueNode::PrefixedConstructor { prefix, arguments, position: pos }, pos)
        }
    }

    // =============================================================================
    // Interpolated string
    // =============================================================================

    // ── Inside impl QuickFuncsSectionParser ─────────────────────────────────────

        fn parse_interpolated_string_content(
        &mut self,
        raw: &str,
        position: Position,
    ) -> (String, Vec<ExprId>) {
        let mut expressions = Vec::new();
        let mut template    = String::new();
        let mut idx         = 0usize;
        let mut last_end    = 0usize;

        for cap in INTERP_PLACEHOLDER_RE.captures_iter(raw) {
            let m0        = cap.get(0).unwrap();
            let expr_text = cap.get(1).unwrap().as_str();

            template.push_str(&raw[last_end..m0.start()]);

            // ── KEY FIX: use the full tokenizer + parser instead of simple regex ──
            // Old code: `self.parse_interpolated_expression(expr_text, position)`
            // which treated `{x + y}` as a single identifier "x + y".
            let expr = parse_interpolated_sub_expr(
                expr_text,
                self.operational_settings,
                self.error_manager.clone(),
                position,
                &mut self.arena,
            );
            expressions.push(expr);

            template.push_str(&format!("{{{}}}", idx));
            idx       += 1;
            last_end   = m0.end();
        }

        template.push_str(&raw[last_end..]);
        (template, expressions)
    }

    fn parse_interpolated_expression(&mut self, text: &str, position: Position) -> ExprId {
        let trimmed = text.trim();

        if let Ok(v) = trimmed.parse::<i32>() {
            return self.lit(ValueNode::Integer { value: v, position }, position);
        }
        if let Ok(v) = trimmed.parse::<i64>() {
            return self.lit(ValueNode::Long { value: v, position }, position);
        }
        if trimmed.ends_with('f') || trimmed.ends_with('F') {
            if let Ok(v) = trimmed[..trimmed.len() - 1].parse::<f32>() {
                return self.lit(ValueNode::Float { value: v, position }, position);
            }
        }

        // Only attempt f64 parse on purely numeric strings to avoid treating "obj.prop" as double
        if trimmed.contains('.') {
            let is_numeric = trimmed.chars().all(|c| c.is_ascii_digit() || matches!(c, '.' | 'e' | 'E' | '+' | '-'));
            if is_numeric {
                if let Ok(v) = trimmed.parse::<f64>() {
                    return self.lit(ValueNode::Double { value: v, position }, position);
                }
            }
        }

        if trimmed.eq_ignore_ascii_case("true") {
            return self.lit(ValueNode::Boolean { value: true, position }, position);
        }
        if trimmed.eq_ignore_ascii_case("false") {
            return self.lit(ValueNode::Boolean { value: false, position }, position);
        }

        if (trimmed.starts_with('"') && trimmed.ends_with('"'))
            || (trimmed.starts_with('\'') && trimmed.ends_with('\''))
        {
            return { let value = self.arena.alloc_str(&trimmed[1..trimmed.len() - 1].to_string()); self.lit(ValueNode::String { value, position: position }, position) };
        }

        if let Some(cap) = INTERP_METHOD_CALL_RE.captures(trimmed) {
            let parts = self.arena.alloc_str_list(&[&cap[1], &cap[2]]);
            let arguments = Some(self.arena.alloc_expr_list(&[]));
            return self.arena.alloc_expr(ExprNode::QualifiedIdentifier { parts, arguments, position });
        }

        if let Some(cap) = INTERP_PROPERTY_RE.captures(trimmed) {
            let parts = self.arena.alloc_str_list(&[&cap[1], &cap[2]]);
            return self.arena.alloc_expr(ExprNode::QualifiedIdentifier { parts, arguments: None, position });
        }

        { let name = self.arena.alloc_str(&trimmed.to_string()); self.arena.alloc_expr(ExprNode::Identifier { name, position: position }) }
    }

    // =============================================================================
    // Function arguments
    // =============================================================================

    fn parse_function_arguments(&mut self) -> ExprList {
        let base = self.scratch_exprs.len();
        let result = self.parse_function_arguments_inner(base);
        self.scratch_exprs.truncate(base);
        result
    }

    fn parse_function_arguments_inner(&mut self, base: usize) -> ExprList {
        

        if !self.expect_symbol('(') {
            return self.arena.alloc_expr_list(&self.scratch_exprs[base..]);
        }
        self.skip_whitespace();

        if self.check_symbol(')') {
            self.advance();
            return self.arena.alloc_expr_list(&self.scratch_exprs[base..]);
        }

        self.current_container_nesting_depth += 1;
        if self.current_container_nesting_depth > MAX_CONTAINER_NESTING_DEPTH {
            let cur = self.current().clone();
            self.error_manager.add_parse_error(
                ParseErrorType::UnexpectedToken,
                format!(
                    "Maximum nesting depth ({}) exceeded. Consider flattening this call chain.",
                    MAX_CONTAINER_NESTING_DEPTH
                ),
                cur.line, cur.column, None,
                self.get_source_line(&cur),
            );
            self.current_container_nesting_depth -= 1;
            return self.arena.alloc_expr_list(&self.scratch_exprs[base..]);
        }

        loop {
            self.skip_whitespace();
            let arg = self.parse_expression(0);
            self.scratch_exprs.push(arg);
            self.skip_whitespace();

            if self.check_symbol(',') {
                self.advance();
                self.skip_whitespace();
                if self.check_symbol(')') {
                    let cur = self.current().clone();
                    self.error_manager.add_parse_error(
                        ParseErrorType::UnexpectedToken,
                        "Trailing comma in function arguments".to_string(),
                        cur.line, cur.column, None,
                        self.get_source_line(&cur),
                    );
                    break;
                }
            } else {
                break;
            }
        }

        if !self.expect_symbol(')') {
            let cur = self.current().clone();
            self.error_manager.add_parse_error(
                ParseErrorType::MissingToken,
                "Expected ')' after function arguments".to_string(),
                cur.line, cur.column, None,
                self.get_source_line(&cur),
            );
        }

        self.current_container_nesting_depth -= 1;
        self.arena.alloc_expr_list(&self.scratch_exprs[base..])
    }

    // In quickfuncs_section_parser.rs
    // impl QuickFuncsSectionParser, near the bottom of the file

    fn convert_expression_to_value(&mut self, expr: ExprId) -> ValueId {
        let node = *self.arena.expr(expr);
        let pos = node.position();
        match node {
            ExprNode::Value { value, .. } => value,
            ExprNode::Identifier { name, .. } => {
                self.arena.alloc_value(ValueNode::Identifier { value: name, position: pos })
            }
            ExprNode::QualifiedIdentifier { parts, arguments: None, .. } => {
                let joined = self
                    .arena
                    .str_list(parts)
                    .iter()
                    .map(|part| self.arena.text(*part))
                    .collect::<Vec<_>>()
                    .join(".");
                let value = self.arena.alloc_str(&joined);
                self.arena.alloc_value(ValueNode::Identifier { value, position: pos })
            }
            _ => self.arena.alloc_value(ValueNode::Expression { expr, position: pos }),
        }
    }

    fn is_lambda_expression(&self) -> bool {
        if !self.check_symbol('(') {
            return false;
        }

        let mut look = self.position;
        let mut depth: i32 = 0;

        while look < self.tokens.len() {
            match self.tokens[look].token_type {
                TokenType::Symbol('(') => depth += 1,
                TokenType::Symbol(')') => {
                    depth -= 1;
                    if depth == 0 {
                        look += 1;
                        // Skip whitespace-like tokens
                        while look < self.tokens.len() {
                            if self.tokens[look].has_blank_value() { look += 1; } else { break; }
                        }
                        if look < self.tokens.len() {
                            return matches!(
                                self.tokens[look].token_type,
                                TokenType::Arrow | TokenType::Symbol('=')
                            );
                        }
                        return false;
                    }
                }
                _ => {}
            }
            look += 1;
        }
        false
    }

 fn parse_lambda_expression(&mut self) -> ExprId {
        let lambda_pos = Position::from_token(self.current());
        let parameters = self.parse_lambda_parameters();
        self.skip_whitespace();

        // Consume `=>` (Arrow token) or the two-symbol `=` `>` fallback.
        if matches!(self.current().token_type, TokenType::Arrow) {
            self.advance();
        } else if self.check_symbol('=') {
            self.advance();
            if !self.expect_symbol('>') {
                let cur = self.current().clone();
                self.error_manager.add_parse_error(
                    ParseErrorType::MissingToken,
                    "Expected '=>' after lambda parameters".to_string(),
                    cur.line,
                    cur.column,
                    None,
                    self.get_source_line(&cur),
                );
                return self.lit(ValueNode::Null { position: lambda_pos }, lambda_pos);
            }
        } else {
            let cur = self.current().clone();
            self.error_manager.add_parse_error(
                ParseErrorType::MissingToken,
                "Expected '=>' after lambda parameters".to_string(),
                cur.line,
                cur.column,
                None,
                self.get_source_line(&cur),
            );
            return self.lit(ValueNode::Null { position: lambda_pos }, lambda_pos);
        }

        self.skip_whitespace();

        // Block body → (statements, Null);  expression body → ([], expr).
        let (block_statements, body) = if self.check_symbol('{') {
            self.parse_lambda_block_body()
        } else {
            (self.arena.alloc_stmt_list(&[]), self.parse_expression(0))
        };

        let param_count = parameters.len();

        let result = {
            let parameters = self.arena.alloc_str_list(&parameters);
            self.lit(
                ValueNode::Lambda { parameters, body, statements: block_statements, position: lambda_pos },
                lambda_pos,
            )
        };

        if self.debug_config.is_verbose {
            self.error_manager.log_debug_with(|| format!(
                "QuickFunctions: lambda with {} params",
                param_count
            ));
        }

        result
    }

    fn parse_lambda_parameters(&mut self) -> Vec<String> {
        let mut params = Vec::new();

        if !self.expect_symbol('(') {
            return params;
        }
        self.skip_whitespace();

        if self.check_symbol(')') {
            self.advance();
            return params;
        }

        loop {
            self.skip_whitespace();

            if let TokenType::Identifier(id) = &self.current().token_type {
                let name = id.to_string();
                self.advance();
                self.skip_whitespace();

                // Skip optional type annotation
                if self.check_symbol('<') {
                    self.advance();
                    self.skip_whitespace();
                    if matches!(
                        self.current().token_type,
                        TokenType::Keyword(_) | TokenType::Identifier(_)
                    ) {
                        self.advance();
                    }
                    self.skip_whitespace();
                    if !self.expect_symbol('>') { break; }
                    self.skip_whitespace();
                }

                params.push(name);

                if self.check_symbol(',') {
                    self.advance();
                } else {
                    break;
                }
            } else {
                let cur = self.current().clone();
                self.error_manager.add_parse_error(
                    ParseErrorType::UnexpectedToken,
                    "Expected parameter name in lambda".to_string(),
                    cur.line, cur.column, None,
                    self.get_source_line(&cur),
                );
                break;
            }
        }

        if !self.expect_symbol(')') {
            let cur = self.current().clone();
            self.error_manager.add_parse_error(
                ParseErrorType::MissingToken,
                "Expected ')' after lambda parameters".to_string(),
                cur.line, cur.column, None,
                self.get_source_line(&cur),
            );
        }

        params
    }

  /// Parse a block-body lambda `{ stmt* }` and return
    /// `(statements, null_body_expr)`.  The caller packages
    /// these into `Value::Lambda { statements, body: Null }`.
    fn parse_lambda_block_body(&mut self) -> (StmtList, ExprId) {
        let base = self.scratch_stmts.len();
        let result = self.parse_lambda_block_body_inner(base);
        self.scratch_stmts.truncate(base);
        result
    }

    fn parse_lambda_block_body_inner(&mut self, base: usize) -> (StmtList, ExprId) {
        let pos = Position::from_token(self.current());

        if !self.expect_symbol('{') {
            let null_body = self.null_expr(pos);
            return (self.arena.alloc_stmt_list(&[]), null_body);
        }

        

        while !self.is_at_end() && !self.check_symbol('}') {
            self.skip_whitespace();
            if self.check_symbol('}') {
                break;
            }

            if let Some(stmt) = self.parse_statement() {
                self.scratch_stmts.push(stmt);
            } else if self.operational_settings.error_handling_strategy
                == ErrorHandlingStrategy::Halt
            {
                break;
            }
            self.skip_whitespace();
        }

        // Consume closing '}'
        if self.check_symbol('}') {
            self.advance();
        } else {
            let cur = self.current().clone();
            self.error_manager.add_parse_error(
                ParseErrorType::MissingToken,
                "Expected '}' to close lambda block".to_string(),
                cur.line,
                cur.column,
                None,
                self.get_source_line(&cur),
            );
        }

        // body is always Null for block lambdas; the interpreter drives
        // execution through `statements`.
        let null_body = self.null_expr(pos);
        (self.arena.alloc_stmt_list(&self.scratch_stmts[base..]), null_body)
    }

    // =============================================================================
    // Helpers
    // =============================================================================

    /// Convert a type-keyword string to the corresponding DataType variant.
    fn str_to_data_type(s: &str) -> Option<DataType> {
    match s {
        "int"       => Some(DataType::Int),
        "long"      => Some(DataType::Long),
        "float"     => Some(DataType::Float),
        "double"    => Some(DataType::Double),
        "string"    => Some(DataType::String),
        "bool"      => Some(DataType::Bool),
        "array"     => Some(DataType::Array),
        "object"    => Some(DataType::Object),
        "tuple"     => Some(DataType::Tuple),
        "hex"       => Some(DataType::Hex),
        "blob"      => Some(DataType::Blob),
        "regex"     => Some(DataType::Regex),
        "date"      => Some(DataType::Date),
        "timestamp" => Some(DataType::Timestamp),
        "enum"      => Some(DataType::Enum),
        "any"       => Some(DataType::Any),   // ← was missing
        _           => None,
    }
}

    fn parse_type_annotation(&mut self) -> Option<DataType> {
    if !self.check_symbol('<') { return None; }
    self.advance(); // consume outer '<'
    self.skip_whitespace();

    let type_token = self.current().clone();

    let type_lower = match &type_token.token_type {
        TokenType::Keyword(kw)    => Some(kw.to_lowercase()),
        TokenType::Identifier(id) => Some(id.to_lowercase()),
        _ => None,
    };

    let base_dt = if let Some(ref s) = type_lower {
        let result = Self::str_to_data_type(s);
        if result.is_none() {
            self.error_manager.add_parse_error(
                ParseErrorType::InvalidType,
                format!("Invalid type annotation '{}'", s),
                type_token.line, type_token.column, None,
                self.get_source_line(&type_token),
            );
        }
        result
    } else {
        self.error_manager.add_parse_error(
            ParseErrorType::InvalidType,
            format!(
                "Expected type name inside '<>', found {}",
                type_token.get_token_value()
            ),
            type_token.line, type_token.column, None,
            self.get_source_line(&type_token),
        );
        None
    };

    if type_lower.is_some() {
        self.advance(); // consume the base type keyword
    } else {
        self.advance(); // skip invalid token
    }
    self.skip_whitespace();

    // Typed-collection syntax: <array<int>>, <tuple<int,bool>>
    let final_dt = match base_dt {
        Some(DataType::Array) if self.check_symbol('<') => {
            self.parse_typed_collection_qf("array")
        }
        Some(DataType::Tuple) if self.check_symbol('<') => {
            self.parse_typed_collection_qf("tuple")
        }
        other => other,
    };

    // Consume the outer '>', handles ">>" split when inner type closed it halfway
    if !self.match_and_consume_closing_angle() {
        let cur = self.current().clone();
        self.error_manager.add_parse_error(
            ParseErrorType::MissingToken,
            "Expected '>' to close type annotation".to_string(),
            cur.line, cur.column, None,
            self.get_source_line(&cur),
        );
        // Error recovery: scan for matching '>' or '>>'
        let mut depth: i32 = 1;
        while !self.is_at_end() && depth > 0 {
            match &self.current().token_type {
                TokenType::Symbol('<') => { depth += 1; self.advance(); }
                TokenType::Symbol('>') => {
                    depth -= 1;
                    self.advance();
                    if depth == 0 { break; }
                }
                TokenType::BitwiseOp(op) if *op == ">>" => {
                    depth -= 2;
                    self.advance();
                    if depth <= 0 { break; }
                }
                _ => { self.advance(); }
            }
        }
    }

    final_dt
}
    /// Parse `<elemType>` (array) or `<e1,e2,...>` (tuple) after the base keyword
/// has been consumed. Handles inner `<` and inner `>` including `>>` split.
fn parse_typed_collection_qf(&mut self, base_kw: &str) -> Option<DataType> {
    self.advance(); // consume inner '<'
    self.skip_whitespace();

    if base_kw == "array" {
        let elem = self.parse_elem_type_keyword_qf();
        self.skip_whitespace();
        if !self.match_and_consume_closing_angle() {
            let cur = self.current().clone();
            self.error_manager.add_parse_error(
                ParseErrorType::MissingToken,
                "Expected '>' to close array element type (e.g. <array<int>>)".to_string(),
                cur.line, cur.column, None,
                self.get_source_line(&cur),
            );
        }
        return Some(match elem {
            Some(e) => DataType::TypedArray(e),
            None    => DataType::Array,
        });
    }

    // tuple: 1–6 comma-separated element types
    let mut elems: [Option<ElemType>; 6] = [None; 6];
    let mut count = 0usize;

    loop {
        self.skip_whitespace();
        if count >= 6 {
            // Skip remaining; semantic analysis will report TUPLE_TOO_LARGE
            while !self.is_at_end() && !self.is_closing_angle() {
                self.advance();
            }
            break;
        }
        let elem = self.parse_elem_type_keyword_qf();
        elems[count] = elem;
        count += 1;
        self.skip_whitespace();
        if self.check_symbol(',') {
            self.advance();
        } else {
            break;
        }
    }

    self.skip_whitespace();
    if !self.match_and_consume_closing_angle() {
        let cur = self.current().clone();
        self.error_manager.add_parse_error(
            ParseErrorType::MissingToken,
            "Expected '>' to close tuple element types (e.g. <tuple<int,bool>>)".to_string(),
            cur.line, cur.column, None,
            self.get_source_line(&cur),
        );
    }

    Some(if count == 0 {
        DataType::Tuple
    } else {
        DataType::TypedTuple(elems)
    })
                }

    fn parse_dotted_path(&mut self) -> Option<String> {
        let mut path = match &self.current().token_type {
            TokenType::Identifier(id) => { let p = id.to_string(); self.advance(); p }
            TokenType::Keyword(kw)    => { let p = kw.to_string(); self.advance(); p }
            _ => return None,
        };

        while self.check_symbol('.') {
            self.advance();
            self.skip_whitespace();

            match &self.current().token_type {
                TokenType::Identifier(id) => {
                    path.push('.');
                    path.push_str(id);
                    self.advance();
                }
                TokenType::Keyword(kw) if Keywords::can_be_identifier_in_context(kw, "QUICKFUNCS") => {
                    let segment = kw.to_string(); // &&'static str -> String
                    path.push('.');
                    path.push_str(&segment);
                    self.advance();
                }
                _ => {
                    let cur = self.current().clone();
                    self.error_manager.add_parse_error(
                        ParseErrorType::UnexpectedToken,
                        "Expected identifier after '.' in path".to_string(),
                        cur.line, cur.column, None,
                        self.get_source_line(&cur),
                    );
                    break;
                }
            }
        }

        Some(path)
    }

// ── parse_elem_type_keyword_qf ────────────────────────────────────────────────
//
// CHANGE: after consuming the base element-type keyword, if the next token is
// `<` we call skip_nested_angle_content to consume the inner annotation.
// ElemType is flat and cannot represent typed sub-collections
// (e.g. the `<int>` in `<array<int>>` when nested inside a tuple), but we
// must consume those tokens to keep the parser in sync.
// Returning the base ElemType (Array, Tuple, etc.) is semantically correct ,
// the inner element type of the sub-collection is simply not tracked.

fn parse_elem_type_keyword_qf(&mut self) -> Option<ElemType> {
    let token = self.current().clone();

    let lower: Option<String> = match &token.token_type {
        TokenType::Keyword(kw)    => Some(kw.to_lowercase()),
        TokenType::Identifier(id) => Some(id.to_lowercase()),
        _ => None,
    };

    match lower {
        Some(ref s) => {
            let elem = ElemType::from_keyword(s.as_str());

            if elem.is_none() {
                self.error_manager.add_parse_error(
                    ParseErrorType::InvalidType,
                    format!(
                        "Unknown element type '{}' in typed collection annotation; \
                         valid types: int, long, float, double, string, bool, \
                         hex, blob, regex, object, date, timestamp, enum, any, array, tuple",
                        s
                    ),
                    token.line,
                    token.column,
                    None,
                    self.get_source_line(&token),
                );
            }

            self.advance(); // consume the type keyword

            // If the element type is itself a typed collection
            // (e.g. `array<int>` nested inside `<tuple<array<int>,bool>>`),
            // consume the inner `<…>` to stay in sync.
            // We do NOT attempt to parse it into a typed ElemType variant
            // because ElemType is deliberately flat (no recursive Box).
            if self.check_symbol('<') {
                self.skip_nested_angle_content();
            }

            elem
        }
        None => {
            self.error_manager.add_parse_error(
                ParseErrorType::InvalidType,
                format!(
                    "Expected element type keyword inside typed collection, found `{}`",
                    token.get_token_value()
                ),
                token.line,
                token.column,
                None,
                self.get_source_line(&token),
            );
            // Do NOT advance, let the caller see the unexpected token and recover.
            None
        }
    }
}

// ── skip_nested_angle_content ─────────────────────────────────────────────────
//
// Consume a balanced `<…>` sequence that starts at the current position (the
// `<` has NOT yet been consumed when this is called).
//
// Angle-bracket token mapping (from the tokenizer):
//   `>`     → Symbol('>')          , one closing angle
//   `>>`    → BitwiseOp(">>")      , two closing angles
//   `>>>`   → BitwiseOp(">>") + Symbol('>'), processed as two separate tokens
//   `>>>>`  → BitwiseOp(">>") + BitwiseOp(">>"), likewise
//
// Because the tokenizer splits `>>>` into `BitwiseOp(">>")` then `Symbol('>')`,
// we never need a special "three-close" case; the two tokens are processed
// sequentially and depth is reduced correctly each time.
//
// When consuming `>>` would close our innermost open level AND leave one
// "extra" `>` that belongs to the outer annotation, we advance past the `>>`
// token and set `pending_angle = true`.  The outer parser's next call to
// `match_and_consume_closing_angle` will then return `true` immediately
// without a further token read, exactly as it does for the normal `>>` split
// in `parse_type_annotation` and `parse_typed_collection_qf`.
fn skip_nested_angle_content(&mut self) {
    let mut depth = 0i32;

    while !self.is_at_end() {
        let tt = self.current().token_type.clone();

        match tt {
            TokenType::Symbol('<') => {
                depth += 1;
                self.advance();
            }

            TokenType::Symbol('>') => {
                if depth == 0 {
                    break;
                }
                depth -= 1;
                self.advance();
                if depth == 0 {
                    break;
                }
            }

            // ">=", one closing angle plus '=' fused by the tokenizer (no space).
            TokenType::ComparisonOp(op) if op == ">=" => {
                if depth == 0 {
                    // The '>' belongs outside our scope, do not consume.
                    break;
                }
                depth -= 1;
                self.advance();
                self.pending_equal = true;
                if depth == 0 {
                    break;
                }
                // depth > 0: the '=' was embedded inside nested content.
                // pending_equal is set; loop continues for the remaining depth.
            }

            // ">>", two closing angles fused by the tokenizer.
            TokenType::BitwiseOp(op) if op == ">>" => {
                match depth {
                    0 => {
                        // Both angles are outside our scope, do not consume.
                        break;
                    }
                    1 => {
                        // First '>' closes our level; second '>' belongs to the outer context.
                        self.advance();
                        self.pending_angle = true;
                        break;
                    }
                    _ => {
                        // depth >= 2: both angles are within our nested content.
                        depth -= 2;
                        self.advance();
                        if depth == 0 {
                            break;
                        }
                    }
                }
            }

            // ">>=", two closing angles plus assignment fused by the tokenizer.
            TokenType::BitwiseOp(op) if op == ">>=" => {
                match depth {
                    0 => {
                        // All three chars are outside our scope, do not consume.
                        break;
                    }
                    1 => {
                        // First '>' closes our level, second '>' is pending outer, '=' is pending.
                        self.advance();
                        self.pending_angle = true;
                        self.pending_equal = true;
                        break;
                    }
                    _ => {
                        // depth >= 2: both '>'s consumed within nested content, '=' is pending.
                        depth -= 2;
                        self.advance();
                        self.pending_equal = true;
                        if depth == 0 {
                            break;
                        }
                    }
                }
            }

            TokenType::EndOfFile => break,

            _ => {
                self.advance();
            }
        }
    }
                }

#[inline]
fn is_closing_angle(&self) -> bool {
    match &self.current().token_type {
        TokenType::Symbol('>') => true,
        TokenType::BitwiseOp(op) if *op == ">>" || *op == ">>=" => true,
        TokenType::ComparisonOp(op) if *op == ">=" => true,
        _ => false,
    }
}

fn match_and_consume_closing_angle(&mut self) -> bool {
    if self.pending_angle {
        self.pending_angle = false;
        return true;
    }
    if self.check_symbol('>') {
        self.advance();
        return true;
    }
    if let TokenType::BitwiseOp(op) = &self.current().token_type {
        if *op == ">>" {
            self.advance();
            self.pending_angle = true;
            return true;
        }
        if *op == ">>=" {
            // Three chars fused: '>' closes inner, '>' is pending outer, '=' is pending assign.
            self.advance();
            self.pending_angle = true;
            self.pending_equal = true;
            return true;
        }
    }
    if let TokenType::ComparisonOp(op) = &self.current().token_type {
        if *op == ">=" {
            // Tokenizer fused '>' and '=' with no space between them.
            // '>' closes this annotation level; '=' is left pending for the caller.
            self.advance();
            self.pending_equal = true;
            return true;
        }
    }
    false
}

    /// Consume a `->`  switch-case arrow (distinct from `=>` scope arrow).
    fn match_arrow(&mut self) -> bool {

        if matches!(self.current().token_type, TokenType::SwitchCase) {
            self.advance();
            return true;
        }
        // Two-symbol fallback: '-' '>'
        if matches!(self.current().token_type, TokenType::Symbol('-'))
            && self.position + 1 < self.tokens.len()
                && matches!(self.tokens[self.position + 1].token_type, TokenType::Symbol('>')) {
                    self.advance();
                    self.advance();
                    return true;
                }
        false
    }

    /// Check for `=>` scope/lambda arrow without consuming.
    fn check_arrow(&self) -> bool {

        matches!(self.current().token_type, TokenType::Arrow)
    }

    // =============================================================================
    // Token navigation
    // =============================================================================

    #[inline]
        fn current(&self) -> &'a Token {
        static EOF_TOKEN: Token = Token {
            token_type: TokenType::EndOfFile,
            line: 1,
            column: 1,
            section: SectionId::None,
        };
        // A copy of the shared slice reference, so the token does not borrow `self` and the
        // arena can be written while the token is still read.
        let tokens: &'a [Token] = self.tokens;
        tokens.get(self.position).unwrap_or(&EOF_TOKEN)
    }

    #[inline]
    fn is_at_end(&self) -> bool {
        self.position >= self.tokens.len()
            || matches!(self.current().token_type, TokenType::EndOfFile)
    }

    #[inline]
    fn advance(&mut self) {
        if self.position < self.tokens.len() {
            self.position += 1;
        }
    }

    #[inline]
    fn check_symbol(&self, symbol: char) -> bool {
        matches!(&self.current().token_type, TokenType::Symbol(s) if *s == symbol)
    }

    #[inline]
    fn expect_symbol(&mut self, symbol: char) -> bool {
        if self.check_symbol(symbol) {
            self.advance();
            true
        } else {
            let cur = self.current().clone();
            self.error_manager.add_parse_error(
                ParseErrorType::MissingToken,
                format!("Expected '{}'", symbol),
                cur.line, cur.column, None,
                self.get_source_line(&cur),
            );
            false
        }
    }

    fn skip_whitespace(&mut self) {
        while !self.is_at_end() {
            match &self.current().token_type {
                // Never skip string tokens, they are content
                TokenType::String(_)
                | TokenType::StringSingle(_)
                | TokenType::InterpolatedString(_) => break,
                // Strip comments
                TokenType::Comment(_) => { self.advance(); continue; }
                _ => {
                    if self.current().has_blank_value() {
                        self.advance();
                    } else {
                        break;
                    }
                }
            }
        }
    }

    fn get_source_line(&self, token: &Token) -> Option<String> {
        let mut source = String::new();
        let mut col = 0usize;
        for t in self.tokens.iter().filter(|t| t.line == token.line) {
            while col < t.column { source.push(' '); col += 1; }
            let v = t.get_token_value();
            col += v.len();
            source.push_str(&v);
        }
        if source.is_empty() { None } else { Some(source) }
    }
}
// ── Free function (outside impl block) ─────────────────────────────────────
//
// Re-tokenises a single interpolated-string placeholder and parses it as a
// full expression. This replaces the old regex-based approach which could not
// handle multi-token placeholders like `{x + y}` or `{x * y}`.
//
// Using a free function (rather than a method) avoids Rust lifetime conflicts
// between the local token Vec and the outer parser's 'a lifetime.
fn parse_interpolated_sub_expr(
    text:                 &str,
    operational_settings: &OperationalSettings,
    error_manager:        ErrorManager,
    position:             Position,
    arena:                &mut Arena,
) -> ExprId {
    use crate::Compiler::Core::Tokenizer::Tokenizer;

    let trimmed = text.trim();
    if trimmed.is_empty() {
        let value = arena.alloc_value(ValueNode::Null { position });
        return arena.alloc_expr(ExprNode::Value { value, position });
    }

    // Re-tokenise the placeholder content with the same compiler settings so
    // keywords, operators, and identifiers are all recognised correctly.
    let tokens = Tokenizer::new_with_error_manager(
        trimmed,
        operational_settings,
        error_manager.clone(),
    ).tokenize().tokens;

    // Only EOF produced: treat it as a bare identifier.
    if tokens.len() <= 1 {
        let name = arena.alloc_str(trimmed);
        return arena.alloc_expr(ExprNode::Identifier { name, position });
    }

    // `tokens` is a locally owned Vec<Token>. The sub-parser borrows it, but
    // `parse_expression(0)` returns an id into the arena, so both the sub-parser
    // and the Vec are dropped at the end of this function. The sub-parser is handed the caller's
    // arena for the call and gives it back, so the id it returns names a node in that arena.
    let mut sub_parser = QuickFuncsSectionParser::new_with_error_manager(
        &tokens,
        operational_settings,
        error_manager,
    );
    std::mem::swap(&mut sub_parser.arena, arena);
    let result = sub_parser.parse_expression(0);
    std::mem::swap(&mut sub_parser.arena, arena);
    result
}
