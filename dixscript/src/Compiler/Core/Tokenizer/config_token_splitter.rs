// ============================================================================
// NOTICE: Full documentation, design decisions, and fix history for this file
// live in docs/dixscript/compiler.md, section "Compiler/Core/Tokenizer/config_token_splitter.rs"
// ============================================================================
//! Splits a full DixScript token stream at the `@CONFIG` section boundary.
//!
//! pipeline
//!
//!   Tokenizer (full source)
//!       ↓
//!   split_config_tokens
//!       ├─ config_tokens → ConfigSectionHandler::process_config_tokens
//!       └─ rest_tokens   → GeneralParser
//!
//! Because the tokenizer runs on the FULL source, all token positions are
//! accurate relative to the original file with no offset arithmetic.

use crate::Compiler::Core::Tokenizer::token::{Token, TokenType};
use super::compact::{CompactTokens, Shape};

/// Result of splitting a full token stream at the `@CONFIG` boundary.
pub struct TokenSplitResult {
    /// Tokens belonging to the `@CONFIG` section — from the `SectionConfig`
    /// token through the section's closing `)`, inclusive.
    /// Empty when the source contains no `@CONFIG` section.
    pub config_tokens: Vec<Token>,

    /// All other tokens in source order, ending with `EndOfFile`.
    /// Forwarded unchanged to `GeneralParser`.
    pub rest_tokens: Vec<Token>,
}

/// Splits `tokens` (the full output of `Tokenizer::tokenize`) at the
/// `@CONFIG` section.
///
/// # Algorithm
/// 1. Find the `SectionConfig` token.
/// 2. From there, locate the opening `(` (skipping any intervening tokens).
/// 3. Track parenthesis depth to find the matching `)`.
/// 4. `config_tokens` = `[SectionConfig ..= closing_paren]`
///    `rest_tokens`   = everything before `SectionConfig` +
///                      everything after `closing_paren`, in order.
///
/// If no `SectionConfig` is found, `config_tokens` is empty and
/// `rest_tokens` receives all tokens.
pub fn split_config_tokens(tokens: Vec<Token>) -> TokenSplitResult {
    // ── 1. Locate @CONFIG ─────────────────────────────────────────────────
    let config_start = match tokens
        .iter()
        .position(|t| matches!(t.token_type, TokenType::SectionConfig))
    {
        Some(i) => i,
        None => {
            return TokenSplitResult {
                config_tokens: vec![],
                rest_tokens:   tokens,
            }
        }
    };

    // ── 2. Find opening '(' ───────────────────────────────────────────────
    let open_paren = match tokens[config_start..]
        .iter()
        .position(|t| matches!(t.token_type, TokenType::Symbol('(')))
    {
        Some(rel) => config_start + rel,
        None => {
            // @CONFIG with no opening paren — treat tail as config, rest before.
            let mut rest = tokens;
            let cfg      = rest.split_off(config_start);
            return TokenSplitResult { config_tokens: cfg, rest_tokens: rest };
        }
    };

    // ── 3. Find matching closing ')' ──────────────────────────────────────
    let mut depth: i32 = 0;
    let mut close_paren: Option<usize> = None;

    for (offset, token) in tokens[open_paren..].iter().enumerate() {
        match &token.token_type {
            TokenType::Symbol('(') => depth += 1,
            TokenType::Symbol(')') => {
                depth -= 1;
                if depth == 0 {
                    close_paren = Some(open_paren + offset);
                    break;
                }
            }
            // Stop scanning at a new section keyword or EOF so a
            // malformed (unclosed) @CONFIG doesn't eat the whole file.
            TokenType::SectionDLM
            | TokenType::SectionEnums
            | TokenType::SectionImports
            | TokenType::SectionQuickFuncs
            | TokenType::SectionData
            | TokenType::SectionSecurity
            | TokenType::SectionRaw
            | TokenType::SectionSchema
            | TokenType::EndOfFile => break,
            _ => {}
        }
    }

    // Fallback for an unclosed section: stop just before EOF.
    let close_paren = close_paren.unwrap_or_else(|| {
        tokens
            .iter()
            .rposition(|t| !matches!(t.token_type, TokenType::EndOfFile))
            .unwrap_or(tokens.len().saturating_sub(1))
    });

    // ── 4. Build the two vecs ─────────────────────────────────────────────
    // The tokens are moved, not cloned: every identifier, string and comment
    // token owns a `String`, so cloning the whole stream cost one allocation
    // per such token.
    let mut rest_tokens: Vec<Token> = tokens;
    let tail: Vec<Token>            = rest_tokens.split_off(close_paren + 1);
    let config_tokens: Vec<Token>   = rest_tokens.split_off(config_start);
    rest_tokens.extend(tail);

    TokenSplitResult { config_tokens, rest_tokens }
  }

/// [`split_config_tokens`] over compact tokens.
pub(crate) struct CompactConfigSplit {
    /// The `@CONFIG` section's tokens, built.
    pub config_tokens: Vec<Token>,
    /// The entries they came from; everything else is the parser's.
    pub config: std::ops::Range<usize>,
    /// [`CompactTokens::shapes`], for the section extraction.
    pub shapes: Vec<Shape>,
    /// [`CompactTokens::rich_entries`].
    pub rich: Vec<u32>,
}

/// Splits off `@CONFIG` as [`split_config_tokens`] does, building only its tokens.
pub(crate) fn split_config_compact(compact: &CompactTokens<'_>) -> CompactConfigSplit {
    let shapes = compact.shapes();
    let rich = compact.rich_entries();
    let config = config_range(&shapes);
    let mut config_tokens = Vec::with_capacity(config.len());
    for index in config.clone() {
        compact.push_entry(index, &rich, &mut config_tokens);
    }
    CompactConfigSplit { config_tokens, config, shapes, rich }
}

/// The entries `split_config_tokens` moves into `config_tokens`.
fn config_range(shapes: &[Shape]) -> std::ops::Range<usize> {
    let Some(start) = shapes.iter().position(|&s| s == Shape::ConfigKeyword) else {
        return 0..0;
    };
    let Some(open) = shapes[start..].iter().position(|&s| s == Shape::OpenParen).map(|i| start + i) else {
        return start..shapes.len();
    };
    let mut depth = 0i32;
    let mut close = None;
    for (i, &shape) in shapes.iter().enumerate().skip(open) {
        match shape {
            Shape::OpenParen => depth += 1,
            Shape::CloseParen => {
                depth -= 1;
                if depth == 0 {
                    close = Some(i);
                    break;
                }
            }
            Shape::SectionKeyword | Shape::End => break,
            _ => {}
        }
    }
    let close = close.unwrap_or_else(|| {
        shapes.iter().rposition(|&s| s != Shape::End).unwrap_or(shapes.len().saturating_sub(1))
    });
    start..close + 1
}

