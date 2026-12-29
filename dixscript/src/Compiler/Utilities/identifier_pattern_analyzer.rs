// ============================================================================
// NOTICE: Full documentation, design decisions, and fix history for this file
// live in docs/dixscript/compiler.md, section "Compiler/Utilities/identifier_pattern_analyzer.rs"
// ============================================================================

use crate::Compiler::Core::Tokenizer::{Token, TokenType};
use crate::Compiler::AST::Position;
use crate::ErrorManager::ErrorManager;

/// Pattern types for identifier sequences
/// Used across DATA and QUICKFUNCS sections
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IdentifierPatternType {
    Unknown,
    SimpleIdentifier,           // x
    LocalFunctionCall,          // func()
    LocalEnumAccess,            // Status.ACTIVE
    ImportedFunctionCall,       // utils.func()
    ImportedEnumAccess,         // utils.Status.ACTIVE
    StaticMethodCall,           // Math.sqrt() (uppercase class)
    TableOrGroupSyntax,         // data.users: or data.users:: (DATA section only)
}

/// Represents an analyzed identifier pattern
#[derive(Debug, Clone)]
pub struct IdentifierPattern {
    pub pattern_type: IdentifierPatternType,
    pub first_part: String,
    pub second_part: Option<String>,
    pub third_part: Option<String>,
    pub position: Position,
}

impl IdentifierPattern {
    pub fn new(
        pattern_type: IdentifierPatternType,
        first_part: String,
        position: Position,
    ) -> Self {
        IdentifierPattern {
            pattern_type,
            first_part,
            second_part: None,
            third_part: None,
            position,
        }
    }

    pub fn with_second(
        pattern_type: IdentifierPatternType,
        first_part: String,
        second_part: String,
        position: Position,
    ) -> Self {
        IdentifierPattern {
            pattern_type,
            first_part,
            second_part: Some(second_part),
            third_part: None,
            position,
        }
    }

    pub fn with_third(
        pattern_type: IdentifierPatternType,
        first_part: String,
        second_part: String,
        third_part: String,
        position: Position,
    ) -> Self {
        IdentifierPattern {
            pattern_type,
            first_part,
            second_part: Some(second_part),
            third_part: Some(third_part),
            position,
        }
    }
}

/// A DATA pattern with the names after the first one borrowed from the tokens.
///
/// What [`IdentifierPatternAnalyzer::classify_data_pattern`] returns. It holds the same facts as
/// [`IdentifierPattern`] without owning a `String`; the first name is the one the caller passed.
#[derive(Debug, Clone, Copy)]
pub(crate) struct DataPattern<'t> {
    pub pattern_type: IdentifierPatternType,
    pub second_part: Option<&'t str>,
    pub third_part: Option<&'t str>,
}

impl<'t> DataPattern<'t> {
    fn one(pattern_type: IdentifierPatternType) -> Self {
        DataPattern { pattern_type, second_part: None, third_part: None }
    }

    fn two(pattern_type: IdentifierPatternType, second: &'t str) -> Self {
        DataPattern { pattern_type, second_part: Some(second), third_part: None }
    }

    fn three(pattern_type: IdentifierPatternType, second: &'t str, third: &'t str) -> Self {
        DataPattern { pattern_type, second_part: Some(second), third_part: Some(third) }
    }
}

/// Identifier pattern analysis utilities
pub struct IdentifierPatternAnalyzer;

impl IdentifierPatternAnalyzer {
    /// Analyze identifier pattern in QUICKFUNCS context
    /// Simpler than DATA - no table/group syntax
    pub fn analyze_quickfuncs_pattern(
        first_identifier: &str,
        position: Position,
        tokens: &[Token],
        current_position: usize,
        error_manager: Option<&ErrorManager>,
    ) -> IdentifierPattern {
        Self::log_debug(
            error_manager,
            format_args!("[QUICKFUNCS] Analyzing pattern: {}", first_identifier),
        );

        let next_token = Self::peek_ahead(tokens, current_position, 1);

        if next_token.is_none() {
            return IdentifierPattern::new(
                IdentifierPatternType::SimpleIdentifier,
                first_identifier.to_string(),
                position,
            );
        }

        let next = next_token.unwrap();

        // Check for function call: identifier(...)
        if let TokenType::Symbol(sym) = &next.token_type {
            if *sym == '(' {
                return IdentifierPattern::new(
                    IdentifierPatternType::LocalFunctionCall,
                    first_identifier.to_string(),
                    position,
                );
            }

            // Check for dot - multiple possibilities
            if *sym == '.' {
                return Self::analyze_dot_pattern_quickfuncs(
                    first_identifier,
                    position,
                    tokens,
                    current_position,
                    error_manager,
                );
            }
        }

        IdentifierPattern::new(
            IdentifierPatternType::SimpleIdentifier,
            first_identifier.to_string(),
            position,
        )
    }

    /// Analyze identifier pattern in DATA context
    /// More complex - includes table/group syntax detection
    pub fn analyze_data_pattern(
        first_identifier: &str,
        position: Position,
        tokens: &[Token],
        current_position: usize,
        error_manager: Option<&ErrorManager>,
    ) -> IdentifierPattern {
        let found = Self::classify_data_pattern(
            first_identifier,
            tokens,
            current_position,
            error_manager,
        );
        IdentifierPattern {
            pattern_type: found.pattern_type,
            first_part: first_identifier.to_string(),
            second_part: found.second_part.map(str::to_string),
            third_part: found.third_part.map(str::to_string),
            position,
        }
    }

    /// [`analyze_data_pattern`](Self::analyze_data_pattern) without the owned strings: it
    /// allocates nothing unless a debug line is actually written.
    pub(crate) fn classify_data_pattern<'t>(
        first_identifier: &str,
        tokens: &'t [Token],
        current_position: usize,
        error_manager: Option<&ErrorManager>,
    ) -> DataPattern<'t> {
        Self::log_debug(
            error_manager,
            format_args!("[DATA] Analyzing pattern: {}", first_identifier),
        );

        let Some(next) = Self::peek_ahead(tokens, current_position, 1) else {
            return DataPattern::one(IdentifierPatternType::SimpleIdentifier);
        };

        match &next.token_type {
            // Function call: identifier(...)
            TokenType::Symbol('(') => DataPattern::one(IdentifierPatternType::LocalFunctionCall),
            // A dot has several possible readings
            TokenType::Symbol('.') => Self::classify_dot_pattern_data(
                first_identifier,
                tokens,
                current_position,
                error_manager,
            ),
            // Table/group syntax: identifier: or identifier::
            TokenType::Symbol(':') | TokenType::DoubleColon => {
                DataPattern::one(IdentifierPatternType::TableOrGroupSyntax)
            }
            _ => DataPattern::one(IdentifierPatternType::SimpleIdentifier),
        }
    }

    // ==================== PRIVATE HELPERS ====================

    fn analyze_dot_pattern_quickfuncs(
        first_identifier: &str,
        position: Position,
        tokens: &[Token],
        current_position: usize,
        error_manager: Option<&ErrorManager>,
    ) -> IdentifierPattern {
        let after_dot = Self::peek_ahead(tokens, current_position, 2);

        if after_dot.is_none() {
            return IdentifierPattern::new(
                IdentifierPatternType::Unknown,
                first_identifier.to_string(),
                position,
            );
        }

        let second_token = after_dot.unwrap();

        // Extract second identifier value
        let second_id = match &second_token.token_type {
            TokenType::Identifier(id) => id.as_str(),
            _ => {
                return IdentifierPattern::new(
                    IdentifierPatternType::SimpleIdentifier,
                    first_identifier.to_string(),
                    position,
                );
            }
        };

        let after_second = Self::peek_ahead(tokens, current_position, 3);

        // STATIC METHOD: ClassName.method() (uppercase first letter)
        if first_identifier.chars().next().is_some_and(|c| c.is_uppercase()) {
            if let Some(token) = after_second {
                if let TokenType::Symbol(sym) = &token.token_type {
                    if *sym == '(' {
                        Self::log_debug(
                            error_manager,
                            format_args!("Pattern: {}.{}() - Static Method", first_identifier, second_id),
                        );
                        return IdentifierPattern::with_second(
                            IdentifierPatternType::StaticMethodCall,
                            first_identifier.to_string(),
                            second_id.to_string(),
                            position,
                        );
                    }
                }
            }
        }

        // IMPORTED FUNCTION: namespace.function() (lowercase first letter)
        if first_identifier.chars().next().is_some_and(|c| c.is_lowercase()) {
            if let Some(token) = after_second {
                if let TokenType::Symbol(sym) = &token.token_type {
                    if *sym == '(' {
                        Self::log_debug(
                            error_manager,
                            format_args!("Pattern: {}.{}() - Imported Function", first_identifier, second_id),
                        );
                        return IdentifierPattern::with_second(
                            IdentifierPatternType::ImportedFunctionCall,
                            first_identifier.to_string(),
                            second_id.to_string(),
                            position,
                        );
                    }
                }
            }
        }

        // IMPORTED ENUM: namespace.EnumName.VALUE (3 parts, no parens)
        if let Some(token) = after_second {
            if let TokenType::Symbol(sym) = &token.token_type {
                if *sym == '.' {
                    let third_part = Self::peek_ahead(tokens, current_position, 4);
                    if let Some(third_token) = third_part {
                        if let TokenType::Identifier(id) = &third_token.token_type {
                            let third_id = id.as_str();
                            let after_third = Self::peek_ahead(tokens, current_position, 5);

                            // Make sure it's NOT followed by '('
                            let is_not_call = after_third.map_or(true, |t| {
                                !matches!(&t.token_type, TokenType::Symbol(s) if *s == '(')
                            });

                            if is_not_call {
                                Self::log_debug(
                                    error_manager,
                                    format_args!(
                                        "Pattern: {}.{}.{} - Imported Enum",
                                        first_identifier, second_id, third_id
                                    ),
                                );
                                return IdentifierPattern::with_third(
                                    IdentifierPatternType::ImportedEnumAccess,
                                    first_identifier.to_string(),
                                    second_id.to_string(),
                                    third_id.to_string(),
                                    position,
                                );
                            }
                        }
                    }
                }
            }
        }

        // LOCAL ENUM: EnumName.VALUE (2 parts, no parens)
        let is_not_call = after_second.map_or(true, |t| {
            !matches!(&t.token_type, TokenType::Symbol(s) if *s == '(')
        });

        if is_not_call {
            Self::log_debug(
                error_manager,
                format_args!("Pattern: {}.{} - Local Enum", first_identifier, second_id),
            );
            return IdentifierPattern::with_second(
                IdentifierPatternType::LocalEnumAccess,
                first_identifier.to_string(),
                second_id.to_string(),
                position,
            );
        }

        IdentifierPattern::new(
            IdentifierPatternType::SimpleIdentifier,
            first_identifier.to_string(),
            position,
        )
    }

    fn classify_dot_pattern_data<'t>(
        first_identifier: &str,
        tokens: &'t [Token],
        current_position: usize,
        error_manager: Option<&ErrorManager>,
    ) -> DataPattern<'t> {
        let Some(second_token) = Self::peek_ahead(tokens, current_position, 2) else {
            return DataPattern::one(IdentifierPatternType::Unknown);
        };

        // Extract second identifier value
        let second_id = match &second_token.token_type {
            TokenType::Identifier(id) => id.as_str(),
            _ => return DataPattern::one(IdentifierPatternType::SimpleIdentifier),
        };

        let after_second = Self::peek_ahead(tokens, current_position, 3);

        // Check for namespace.function()
        if let Some(token) = after_second {
            if let TokenType::Symbol('(') = token.token_type {
                Self::log_debug(
                    error_manager,
                    format_args!("Pattern: {}.{}() - Imported Function", first_identifier, second_id),
                );
                return DataPattern::two(IdentifierPatternType::ImportedFunctionCall, second_id);
            }
        }

        // Check for namespace.Enum.VALUE (3 parts)
        if let Some(token) = after_second {
            if let TokenType::Symbol('.') = token.token_type {
                if let Some(third_token) = Self::peek_ahead(tokens, current_position, 4) {
                    if let TokenType::Identifier(id) = &third_token.token_type {
                        let third_id = id.as_str();

                        // Not followed by ( or : or ::
                        // Handles: comma, newline, identifier, or end of tokens
                        let is_enum = match Self::peek_ahead(tokens, current_position, 5) {
                            None => true,
                            Some(t) => match &t.token_type {
                                TokenType::Symbol(s) => *s != '(' && *s != ':',
                                TokenType::DoubleColon => false,
                                _ => true, // comma, newline, identifier, etc.
                            },
                        };

                        if is_enum {
                            Self::log_debug(
                                error_manager,
                                format_args!(
                                    "Pattern: {}.{}.{} - Imported Enum",
                                    first_identifier, second_id, third_id
                                ),
                            );
                            return DataPattern::three(
                                IdentifierPatternType::ImportedEnumAccess,
                                second_id,
                                third_id,
                            );
                        }
                    }
                }
            }
        }

        // Local enum: Enum.VALUE, when not followed by '(' or ':' or '::'.
        // Handles: enum followed by comma, newline, identifier, or end of tokens.
        // DoubleColon is checked explicitly so table syntax is not read as an enum.
        let is_local_enum = match after_second {
            None => true, // Nothing after = local enum
            Some(t) => match &t.token_type {
                TokenType::Symbol(s) => *s != '(' && *s != ':', // Symbol but not call or table
                TokenType::DoubleColon => false, // Explicitly not enum (table syntax)
                _ => true, // Non-symbol (comma, newline, identifier) = local enum
            },
        };

        if is_local_enum {
            Self::log_debug(
                error_manager,
                format_args!("Pattern: {}.{} - Local Enum", first_identifier, second_id),
            );
            return DataPattern::two(IdentifierPatternType::LocalEnumAccess, second_id);
        }

        // Check for table syntax: identifier.property: or identifier.property::
        if let Some(token) = after_second {
            if let TokenType::Symbol(':') = token.token_type {
                Self::log_debug(
                    error_manager,
                    format_args!("Pattern: {}.{}: - Table Property", first_identifier, second_id),
                );
                return DataPattern::two(IdentifierPatternType::TableOrGroupSyntax, second_id);
            }

            if matches!(token.token_type, TokenType::DoubleColon) {
                Self::log_debug(
                    error_manager,
                    format_args!("Pattern: {}.{}:: - Group Array", first_identifier, second_id),
                );
                return DataPattern::two(IdentifierPatternType::TableOrGroupSyntax, second_id);
            }
        }

        // Fallback: simple identifier
        DataPattern::one(IdentifierPatternType::SimpleIdentifier)
    }

    /// Peek ahead N tokens without advancing position
    /// Returns None if out of bounds
    fn peek_ahead(tokens: &[Token], current_position: usize, offset: usize) -> Option<&Token> {
        let look_ahead_pos = current_position.checked_add(offset)?;
        tokens.get(look_ahead_pos)
    }

    /// Helper for debug logging (only logs if errorManager present and debug enabled)
    fn log_debug(error_manager: Option<&ErrorManager>, message: std::fmt::Arguments<'_>) {
        if let Some(em) = error_manager {
            em.log_debug_with(|| format!("[IdentifierPatternAnalyzer] {}", message));
        }
    }
}