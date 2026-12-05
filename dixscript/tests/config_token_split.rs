// ============================================================================
// NOTICE: Full documentation, design decisions, and fix history for this file
// live in docs/dixscript/compiler.md, section "tests/config_token_split.rs"
// ============================================================================
//! `split_config_tokens` moves the tokens of a stream into two vectors. It used to clone them
//! (one allocation for every identifier, string and comment token); this checks the moving version
//! against the cloning algorithm it replaced, on streams of every shape the splitter treats
//! differently.

use dixscript::Compiler::Core::Config::OperationalSettings;
use dixscript::Compiler::Core::Tokenizer::{split_config_tokens, Token, TokenType, Tokenizer};

/// The splitter as it was before the change: the same steps, with `to_vec` copies.
fn reference_split(tokens: Vec<Token>) -> (Vec<Token>, Vec<Token>) {
    let config_start = match tokens.iter().position(|t| matches!(t.token_type, TokenType::SectionConfig)) {
        Some(i) => i,
        None => return (vec![], tokens),
    };
    let open_paren = match tokens[config_start..]
        .iter()
        .position(|t| matches!(t.token_type, TokenType::Symbol('(')))
    {
        Some(rel) => config_start + rel,
        None => return (tokens[config_start..].to_vec(), tokens[..config_start].to_vec()),
    };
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
    let close_paren = close_paren.unwrap_or_else(|| {
        tokens
            .iter()
            .rposition(|t| !matches!(t.token_type, TokenType::EndOfFile))
            .unwrap_or(tokens.len().saturating_sub(1))
    });
    let config = tokens[config_start..=close_paren].to_vec();
    let mut rest = tokens[..config_start].to_vec();
    if close_paren + 1 < tokens.len() {
        rest.extend_from_slice(&tokens[close_paren + 1..]);
    }
    (config, rest)
}

fn tokens_of(source: &str) -> Vec<Token> {
    let settings = OperationalSettings::default();
    Tokenizer::new(source, &settings).tokenize().tokens
}

fn describe(tokens: &[Token]) -> Vec<String> {
    tokens
        .iter()
        .map(|t| format!("{:?} @{}:{} {:?}", t.token_type, t.line, t.column, t.section))
        .collect()
}

fn assert_same_split(label: &str, source: &str) {
    let tokens = tokens_of(source);
    let (want_config, want_rest) = reference_split(tokens.clone());
    let got = split_config_tokens(tokens);
    assert_eq!(describe(&got.config_tokens), describe(&want_config), "{}: config tokens", label);
    assert_eq!(describe(&got.rest_tokens), describe(&want_rest), "{}: rest tokens", label);
}

const DATA: &str = "@DATA(\n    app:\n        name = \"split\",\n        count = 3,\n        tags = [\"a\", \"b\"]\n)\n";

#[test]
fn no_config_section_leaves_every_token_in_rest() {
    assert_same_split("no config", DATA);
    let got = split_config_tokens(tokens_of(DATA));
    assert!(got.config_tokens.is_empty());
    assert!(!got.rest_tokens.is_empty());
}

#[test]
fn a_closed_config_section_is_cut_out_whole() {
    let source = format!("@CONFIG(\n    version -> \"1.0.0\",\n    author -> \"me\"\n)\n\n{}", DATA);
    assert_same_split("config first", &source);
    let got = split_config_tokens(tokens_of(&source));
    assert!(matches!(got.config_tokens.first().map(|t| &t.token_type), Some(TokenType::SectionConfig)));
    assert!(matches!(got.config_tokens.last().map(|t| &t.token_type), Some(TokenType::Symbol(')'))));
    assert!(got.rest_tokens.iter().all(|t| !matches!(t.token_type, TokenType::SectionConfig)));
    assert!(matches!(got.rest_tokens.last().map(|t| &t.token_type), Some(TokenType::EndOfFile)));
}

#[test]
fn a_config_section_between_two_others_keeps_the_order_of_the_rest() {
    let source = format!(
        "@ENUMS(\n    Color {{ RED = 1, BLUE = 2 }}\n)\n\n@CONFIG(\n    version -> \"1.0.0\"\n)\n\n{}",
        DATA
    );
    assert_same_split("config in the middle", &source);
}

#[test]
fn parentheses_inside_the_config_section_do_not_end_it_early() {
    let source = format!("@CONFIG(\n    version -> \"1.0.0\",\n    note -> \"a (b) c\"\n)\n{}", DATA);
    assert_same_split("nested parentheses", &source);
}

#[test]
fn an_unclosed_config_section_stops_at_the_next_section() {
    let source = format!("@CONFIG(\n    version -> \"1.0.0\"\n\n{}", DATA);
    assert_same_split("unclosed before a section", &source);
}

#[test]
fn an_unclosed_config_section_at_the_end_takes_the_tail() {
    assert_same_split("unclosed at the end", "@CONFIG(\n    version -> \"1.0.0\"");
}

#[test]
fn a_config_keyword_without_a_parenthesis_splits_at_the_keyword() {
    assert_same_split("no paren", "@CONFIG version\n");
    assert_same_split("no paren after data", &format!("{}@CONFIG version\n", DATA));
}

#[test]
fn an_empty_source_splits_without_panicking() {
    assert_same_split("empty", "");
}

#[test]
fn the_tokens_keep_their_text_when_they_are_moved() {
    // Identifier, string and comment tokens own their text; a move must not lose or swap it.
    let source = "@CONFIG(\n    version -> \"1.0.0\"\n)\n// comment text\n@DATA(\n    alpha_beta:\n        gamma = \"delta\"\n)\n";
    let got = split_config_tokens(tokens_of(source));
    let rest = describe(&got.rest_tokens).join("\n");
    assert!(rest.contains("alpha_beta"), "{}", rest);
    assert!(rest.contains("delta"), "{}", rest);
    let config = describe(&got.config_tokens).join("\n");
    assert!(config.contains("1.0.0"), "{}", config);
}
