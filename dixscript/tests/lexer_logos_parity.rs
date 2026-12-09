// ============================================================================
// NOTICE: Full documentation, design decisions, and fix history for this file
// live in docs/dixscript/compiler.md, section "tests/lexer_logos_parity.rs"
// ============================================================================
//! The `logos` lexer in `benches/support/logos_lexer.rs` finds the same tokens as DixScript's
//! lexer on every input of `benches/lexer_vs_logos.rs`.
//!
//! A throughput comparison only means something if both lexers do the same work, so this fails
//! when they stop finding the same tokens. Tokens are compared by family and in order: a number
//! of any form is a number, an operator or a symbol is punctuation, and so on.

use dixscript::Compiler::Core::Config::OperationalSettings;
use dixscript::Compiler::Core::Tokenizer::{TokenType, Tokenizer};

#[path = "../benches/support/lexer_inputs.rs"]
mod lexer_inputs;
#[path = "../benches/support/logos_lexer.rs"]
mod logos_lexer;

use logos_lexer::Tok;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Family {
    LineOrBlockComment,
    Section,
    Str,
    InterpolatedStr,
    HexColor,
    Timestamp,
    Date,
    Number,
    Identifier,
    Bool,
    Keyword,
    Punct,
    Error,
}

fn family_of_logos(token: Result<Tok, ()>) -> Family {
    match token {
        Err(()) => Family::Error,
        Ok(Tok::LineComment | Tok::BlockComment) => Family::LineOrBlockComment,
        Ok(Tok::Section) => Family::Section,
        // A backtick string is a `String` token in the hand-written lexer, like the quoted ones.
        Ok(Tok::Str | Tok::RawStr) => Family::Str,
        Ok(Tok::InterpolatedStr) => Family::InterpolatedStr,
        Ok(Tok::HexColor) => Family::HexColor,
        Ok(Tok::Timestamp) => Family::Timestamp,
        Ok(Tok::Date) => Family::Date,
        Ok(Tok::Hex | Tok::Binary | Tok::Float | Tok::Integer) => Family::Number,
        Ok(Tok::Identifier) => Family::Identifier,
        Ok(Tok::Bool) => Family::Bool,
        Ok(Tok::Keyword) => Family::Keyword,
        Ok(Tok::Punct) => Family::Punct,
    }
}

fn family_of_dixscript(token: &TokenType) -> Option<Family> {
    Some(match token {
        TokenType::EndOfFile => return None,
        TokenType::Comment(_) => Family::LineOrBlockComment,
        TokenType::SectionConfig
        | TokenType::SectionImports
        | TokenType::SectionDLM
        | TokenType::SectionEnums
        | TokenType::SectionQuickFuncs
        | TokenType::SectionData
        | TokenType::SectionSecurity
        | TokenType::SectionRaw
        | TokenType::SectionSchema => Family::Section,
        TokenType::String(_) | TokenType::StringSingle(_) => Family::Str,
        TokenType::InterpolatedString(_) => Family::InterpolatedStr,
        TokenType::HexColor(_) => Family::HexColor,
        TokenType::Timestamp(_) => Family::Timestamp,
        TokenType::Date(_) => Family::Date,
        TokenType::Integer(_)
        | TokenType::Long(_)
        | TokenType::Float(_)
        | TokenType::Double(_)
        | TokenType::ScientificNotation(_) => Family::Number,
        TokenType::Identifier(_) => Family::Identifier,
        TokenType::Bool(_) => Family::Bool,
        TokenType::Keyword(_) => Family::Keyword,
        TokenType::Symbol(_)
        | TokenType::ArithmeticOp(_)
        | TokenType::ArithmeticAssignOp(_)
        | TokenType::ComparisonOp(_)
        | TokenType::LogicalOp(_)
        | TokenType::BitwiseOp(_)
        | TokenType::DoubleColon
        | TokenType::Arrow
        | TokenType::SwitchCase => Family::Punct,
        TokenType::Error(_) => Family::Error,
        other => panic!("a token type the parity test does not map: {:?}", other),
    })
}

fn families_of_dixscript(input: &str) -> Vec<Family> {
    let settings = OperationalSettings::default();
    Tokenizer::new(input, &settings)
        .tokenize()
        .tokens
        .iter()
        .filter_map(|t| family_of_dixscript(&t.token_type))
        .collect()
}

fn assert_same_tokens(name: &str, input: &str) {
    let ours = families_of_dixscript(input);
    let theirs: Vec<Family> = logos_lexer::kinds(input).into_iter().map(family_of_logos).collect();
    if let Some(at) = (0..ours.len().min(theirs.len())).find(|&i| ours[i] != theirs[i]) {
        let from = at.saturating_sub(3);
        panic!(
            "{}: first difference at token {}\n  dixscript: {:?}\n  logos:     {:?}",
            name,
            at,
            &ours[from..(at + 4).min(ours.len())],
            &theirs[from..(at + 4).min(theirs.len())],
        );
    }
    assert_eq!(ours.len(), theirs.len(), "{}: one lexer stops early", name);
    assert!(!theirs.contains(&Family::Error), "{}: logos reported an error token", name);
}

#[test]
fn both_lexers_find_the_same_tokens_on_every_benchmark_input() {
    for (name, input) in lexer_inputs::all_inputs() {
        assert_same_tokens(name, &input);
    }
}

#[test]
fn both_lexers_agree_on_small_hand_written_cases() {
    for (name, input) in [
        ("numbers", "a = 1  b = -2  c = 3.5  d = 1e5  e = 2.5f  f = 0xFF  g = 0b101  h = 1_000L"),
        ("dates", "when = 2025-01-15  at = 2025-01-15T10:30:00Z  zone = 2025-01-15T10:30:00+05:30"),
        ("strings", "s = \"a\\nb\"  t = 'c'  u = `raw`  v = \"\""),
        ("words", "if else true false null truee if-x a-b_c _x x1"),
        ("operators", "a => b :: c -> d ** e == f != g <= h >= i && j || k << l >> m += n"),
        ("comments", "x // line\n/* block\nspan */ y"),
        ("colors", "c = #FF00AA d = #fff"),
    ] {
        assert_same_tokens(name, input);
    }
}
