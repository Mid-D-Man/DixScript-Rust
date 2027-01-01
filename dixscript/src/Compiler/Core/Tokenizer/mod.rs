// ============================================================================
// NOTICE: Full documentation, design decisions, and fix history for this file
// live in docs/dixscript/compiler.md, section "Compiler/Core/Tokenizer/mod.rs"
// ============================================================================
//! Tokenizer - for the Lexical analysis

pub mod lexer;
pub mod token;
pub mod token_text;
pub mod compact;
mod token_source;
pub(crate) use token_source::{CompactSection, Cursor, Kind, TokenSource};

/// Compile-time character classification tables.
/// Shared by the lexer's hot paths for branch-free byte classification.
pub mod char_tables;

/// Platform-specific whitespace-end finder used by `skip_whitespace`.
/// Kept `pub(crate)` — callers outside the tokenizer always go through
/// `Tokenizer::tokenize`, never through the platform internals directly.
pub(crate) mod platform;

/// Token-stream splitter for the Approach-B (tokeniser-first) pipeline.
/// Separates `@CONFIG` tokens from the rest so `ConfigSectionHandler` can
/// process config with accurate source positions without stripping the source.
pub mod config_token_splitter;

pub use lexer::{
    Tokenizer,
    TokenizationResult,
    TokenizationMetadata,
    PrefixedConstructorInfo,
    StaticCallInfo,
};
pub use token::{Token, TokenType, TokenExtensions};
pub use token_text::TokenText;
pub use compact::{CompactTokens, RawKind, RawToken};
pub use config_token_splitter::{split_config_tokens, TokenSplitResult};
