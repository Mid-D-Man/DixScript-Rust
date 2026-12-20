// ============================================================================
// NOTICE: Full documentation, design decisions, and fix history for this file
// live in docs/dixscript/compiler.md, section "benches/support/logos_lexer.rs"
// ============================================================================
//! A `logos` lexer for DixScript's token families, for `lexer_vs_logos`.
//!
//! This is the comparison lexer: the same families of token the hand-written lexer produces
//! (comments, section names, three kinds of string, hex colors, dates and timestamps, the numeric
//! forms, the 36 reserved words, identifiers with inner dashes, and the operators), written the
//! way `logos` is meant to be used. `tests/lexer_logos_parity.rs` checks that on every input of
//! the benchmark it finds the same tokens in the same order as the hand-written lexer, so the two
//! are timed on the same work.
//!
//! What it does not do, and the hand-written lexer does: track line and column, build the
//! `String` of an identifier, string or comment, report a lexical error with a suggestion, or
//! change what it accepts by section. `logos` yields a kind and a byte span; `owned_tokens` below
//! adds the text copies for a fairer second number.
//!
//! The crate is `logos` 0.15, the newest line that builds on the repository's Rust 1.75.

#![allow(dead_code)]

use logos::{Lexer, Logos};

/// Scans to the end of a `/* ... */` comment. An unterminated comment takes the rest of the input
/// and is an error token, as in the hand-written lexer.
fn block_comment(lex: &mut Lexer<Tok>) -> bool {
    let rest = lex.remainder();
    match rest.find("*/") {
        Some(end) => {
            lex.bump(end + 2);
            true
        }
        None => {
            lex.bump(rest.len());
            false
        }
    }
}

#[derive(Logos, Debug, Clone, Copy, PartialEq, Eq)]
#[logos(skip r"[ \t\r\n]+")]
pub enum Tok {
    // ── Comments ─────────────────────────────────────────────────────────────
    #[regex(r"//[^\n]*")]
    LineComment,
    #[token("/*", block_comment)]
    BlockComment,

    // ── Sections: `@CONFIG`, `@DATA`, ... ────────────────────────────────────
    #[regex(r"@[A-Za-z]+")]
    Section,

    // ── Strings ──────────────────────────────────────────────────────────────
    #[regex(r#""([^"\\\n]|\\.)*""#)]
    #[regex(r"'([^'\\\n]|\\.)*'")]
    Str,
    #[regex(r#"\$"([^"\\\n]|\\.)*""#)]
    #[regex(r"\$'([^'\\\n]|\\.)*'")]
    InterpolatedStr,
    #[regex(r"`[^`]*`")]
    RawStr,

    // ── Colors, dates, numbers ───────────────────────────────────────────────
    #[regex(r"#[0-9A-Fa-f]{1,8}")]
    HexColor,
    #[regex(r"[0-9]{4}-[0-9]{2}-[0-9]{2}T[0-9]{2}:[0-9]{2}:[0-9]{2}(\.[0-9]+)?(Z|[+-][0-9]{2}:[0-9]{2})?")]
    Timestamp,
    #[regex(r"[0-9]{4}-[0-9]{2}-[0-9]{2}")]
    Date,
    #[regex(r"0[xX][0-9A-Fa-f_]+[lL]?")]
    Hex,
    #[regex(r"0[bB][01_]+[lL]?")]
    Binary,
    #[regex(r"-?[0-9][0-9_]*\.[0-9][0-9_]*([eE][+-]?[0-9]+)?[fF]?")]
    #[regex(r"-?[0-9][0-9_]*[eE][+-]?[0-9]+[fF]?")]
    Float,
    #[regex(r"-?[0-9][0-9_]*[lLfF]?")]
    Integer,

    // ── Words ────────────────────────────────────────────────────────────────
    #[regex(r"[A-Za-z_][A-Za-z0-9_]*(-[A-Za-z_][A-Za-z0-9_]*)*")]
    Identifier,
    #[token("true")]
    #[token("false")]
    Bool,
    #[token("null")]
    #[token("if")]
    #[token("else")]
    #[token("elif")]
    #[token("then")]
    #[token("and")]
    #[token("or")]
    #[token("not")]
    #[token("int")]
    #[token("hex")]
    #[token("chk")]
    #[token("let")]
    #[token("mut")]
    #[token("any")]
    #[token("enum")]
    #[token("date")]
    #[token("bool")]
    #[token("blob")]
    #[token("miss")]
    #[token("from")]
    #[token("float")]
    #[token("tuple")]
    #[token("regex")]
    #[token("array")]
    #[token("const")]
    #[token("long")]
    #[token("string")]
    #[token("double")]
    #[token("object")]
    #[token("return")]
    #[token("global")]
    #[token("verify")]
    #[token("timestamp")]
    #[token("from_cloud")]
    Keyword,

    // ── Operators and symbols ────────────────────────────────────────────────
    #[token("**=")]
    #[token("<<=")]
    #[token(">>=")]
    #[token(">_<")]
    #[token("=>")]
    #[token("::")]
    #[token("->")]
    #[token("**")]
    #[token("%%")]
    #[token("%&")]
    #[token("&%")]
    #[token("++")]
    #[token("--")]
    #[token("+=")]
    #[token("-=")]
    #[token("*=")]
    #[token("/=")]
    #[token("%=")]
    #[token("==")]
    #[token("!=")]
    #[token("<=")]
    #[token(">=")]
    #[token("&&")]
    #[token("||")]
    #[token("<<")]
    #[token(">>")]
    #[token("~?")]
    #[token("&=")]
    #[token("|=")]
    #[token("^=")]
    #[regex(r"[!-/:-@\[-\^`{-~]")]
    Punct,
}

/// The tokens of `input`, counted. Errors count as tokens: each is one the hand-written lexer
/// would also have reported as a token (an `Error` token) or skipped.
pub fn count_tokens(input: &str) -> usize {
    let mut n = 0;
    let mut lexer = Tok::lexer(input);
    while let Some(token) = lexer.next() {
        std::hint::black_box((&token, lexer.span()));
        n += 1;
    }
    n
}

/// A token as the hand-written lexer holds one: a kind, and an owned copy of the text when the
/// token carries any (identifiers, strings, numbers, colors, dates, comments).
#[derive(Debug, Clone)]
pub struct OwnedToken {
    pub kind: Result<Tok, ()>,
    pub start: usize,
    pub text: Option<String>,
}

pub fn owned_tokens(input: &str) -> Vec<OwnedToken> {
    let mut out = Vec::with_capacity(input.len() / 6);
    let mut lexer = Tok::lexer(input);
    while let Some(kind) = lexer.next() {
        let text = match kind {
            Ok(
                Tok::Identifier | Tok::Str | Tok::InterpolatedStr | Tok::RawStr | Tok::HexColor
                | Tok::Timestamp | Tok::Date | Tok::Hex | Tok::Binary | Tok::Float | Tok::Integer
                | Tok::LineComment | Tok::BlockComment,
            ) => Some(lexer.slice().to_string()),
            _ => None,
        };
        out.push(OwnedToken { kind, start: lexer.span().start, text });
    }
    out
}

/// The tokens of `input` kept the way a lexer that stores its output keeps them: a kind and a span,
/// 12 bytes, in a `Vec`. This is the work `DixScript compact` does apart from line and column, and
/// what `count_tokens` (which keeps nothing and calls `black_box` on every token) leaves out. Errors
/// are tokens, as in `count_tokens`.
pub fn stored_tokens(input: &str) -> Vec<(Result<Tok, ()>, u32, u32)> {
    let mut out = Vec::with_capacity(input.len() / 6);
    let mut lexer = Tok::lexer(input);
    while let Some(kind) = lexer.next() {
        let span = lexer.span();
        out.push((kind, span.start as u32, span.end as u32));
    }
    out
}

/// Kinds in order, for the parity test.
pub fn kinds(input: &str) -> Vec<Result<Tok, ()>> {
    Tok::lexer(input).collect()
}
