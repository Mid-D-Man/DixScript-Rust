// ============================================================================
// NOTICE: Full documentation, design decisions, and fix history for this file
// live in docs/dixscript/compiler.md, section "tests/lexer_fast_paths.rs"
// ============================================================================
//! The lexer's fast paths, checked against references that do not share their code.
//!
//! `tests/lexer_golden.rs` pins the whole output; these tests say what each fast path must do and
//! fail with a reason: the whitespace skipper (its short-run loop and its vector path meet at 16
//! bytes), the keyword table that replaced the `phf` map, the punctuation and identifier
//! shortcuts at the start of `scan_token`, and the text spans cut from `&str` and from bytes.

use dixscript::Compiler::Core::Config::OperationalSettings;
use dixscript::Compiler::Core::Tokenizer::{Token, TokenType, Tokenizer};

fn tokens_of(source: &[u8]) -> Vec<Token> {
    let settings = OperationalSettings::default();
    Tokenizer::new_from_bytes(source, &settings).tokenize().tokens
}

fn tokens_of_text(source: &str) -> Vec<Token> {
    let settings = OperationalSettings::default();
    Tokenizer::new(source, &settings).tokenize().tokens
}

/// Line and column (both 1-based) of the byte just after `prefix`, by the plainest possible rule:
/// a newline starts a new line, every other byte is one column.
fn position_after(prefix: &[u8]) -> (usize, usize) {
    let mut line = 1;
    let mut column = 1;
    for &b in prefix {
        if b == b'\n' { line += 1; column = 1; } else { column += 1; }
    }
    (line, column)
}

fn xorshift(state: &mut u64) -> u64 {
    *state ^= *state << 13;
    *state ^= *state >> 7;
    *state ^= *state << 17;
    *state
}

#[test]
fn whitespace_runs_of_every_length_place_the_next_token() {
    // Runs of 0 to 40 bytes cross the 16-byte point where the short loop hands over to the vector
    // path. Each run is random over space, tab, carriage return and newline.
    let mut state = 0x2545F4914F6CDD1Du64;
    for len in 0..=40usize {
        for _ in 0..400 {
            let run: Vec<u8> = (0..len)
                .map(|_| match xorshift(&mut state) % 6 {
                    0 | 1 | 2 => b' ',
                    3 => b'\t',
                    4 => b'\r',
                    _ => b'\n',
                })
                .collect();
            let mut source = run.clone();
            source.push(b'x');
            let tokens = tokens_of(&source);
            let (line, column) = position_after(&run);
            let first = &tokens[0];
            assert_eq!(first.token_type, TokenType::Identifier("x".into()), "{:?}", run);
            assert_eq!((first.line, first.column), (line, column), "run {:?}", run);

            // And the end of input after a run of whitespace, with no token after it.
            let eof = tokens_of(&run);
            let last = eof.last().unwrap();
            assert_eq!(last.token_type, TokenType::EndOfFile);
            assert_eq!((last.line, last.column), position_after(&run), "trailing run {:?}", run);
        }
    }
}

#[test]
fn a_single_space_between_tokens_moves_one_column() {
    let tokens = tokens_of(b"a b  c   d");
    let columns: Vec<usize> = tokens.iter().take(4).map(|t| t.column).collect();
    assert_eq!(columns, vec![1, 3, 6, 10]);
}

const KEYWORDS: [&str; 36] = ["if", "or", "and", "not", "int", "hex", "chk", "let", "mut", "any", "true", "null", "else", "elif", "then", "enum", "date", "bool", "blob", "miss", "from", "false", "float", "tuple", "regex", "array", "const", "long", "string", "double", "object", "return", "global", "verify", "timestamp", "from_cloud"];

fn first_token_type(word: &str) -> TokenType {
    tokens_of_text(word).remove(0).token_type
}

#[test]
fn every_reserved_word_is_a_keyword_and_nothing_near_it_is() {
    for word in KEYWORDS {
        let expected = match word {
            "true"  => TokenType::Bool(true),
            "false" => TokenType::Bool(false),
            _ => TokenType::Keyword(KEYWORDS.iter().find(|k| **k == word).copied().unwrap()),
        };
        assert_eq!(first_token_type(word), expected, "{}", word);

        // One byte more, one byte fewer, other case, and a letter changed: none is the word.
        let longer = format!("{}x", word);
        assert_eq!(first_token_type(&longer), TokenType::Identifier(longer.as_str().into()), "{}", longer);
        let shorter = &word[..word.len() - 1];
        if !KEYWORDS.contains(&shorter) && !shorter.is_empty() {
            assert_eq!(first_token_type(shorter), TokenType::Identifier(shorter.into()), "{}", shorter);
        }
        let upper = word.to_uppercase();
        assert_eq!(first_token_type(&upper), TokenType::Identifier(upper.as_str().into()), "{}", upper);
        let mut changed = word.to_string().into_bytes();
        let last = changed.len() - 1;
        changed[last] = if changed[last] == b'z' { b'y' } else { changed[last] + 1 };
        let changed = String::from_utf8(changed).unwrap();
        if !KEYWORDS.contains(&changed.as_str()) {
            assert_eq!(first_token_type(&changed), TokenType::Identifier(changed.as_str().into()), "{}", changed);
        }
    }
}

#[test]
fn a_keyword_is_only_a_keyword_as_a_whole_word() {
    let tokens = tokens_of_text("if_x x_if if-x if");
    let kinds: Vec<&TokenType> = tokens.iter().take(4).map(|t| &t.token_type).collect();
    assert_eq!(kinds[0], &TokenType::Identifier("if_x".into()));
    assert_eq!(kinds[1], &TokenType::Identifier("x_if".into()));
    assert_eq!(kinds[2], &TokenType::Identifier("if-x".into()));
    assert_eq!(kinds[3], &TokenType::Keyword("if"));
}

#[test]
fn text_spans_are_the_same_from_text_and_from_bytes() {
    let source = "\"caf\u{e9} \u{20ac}\" // na\u{ef}ve \u{1f600}\nname 'single \u{e9}'";
    let from_text  = tokens_of_text(source);
    let from_bytes = tokens_of(source.as_bytes());
    assert_eq!(from_text.len(), from_bytes.len());
    for (a, b) in from_text.iter().zip(&from_bytes) {
        assert_eq!(a.token_type, b.token_type);
        assert_eq!((a.line, a.column), (b.line, b.column));
    }
    assert!(from_text.iter().any(|t| matches!(&t.token_type, TokenType::String(s) if s == "caf\u{e9} \u{20ac}")));
}

#[test]
fn a_span_that_is_not_valid_utf8_has_empty_text() {
    // Only the bytes entry point can see invalid UTF-8. A string literal whose bytes are not valid
    // gets the empty text, as it always did, and the tokens after it are unaffected.
    let tokens = tokens_of(b"\"a\xffb\" name");
    assert!(matches!(&tokens[0].token_type, TokenType::String(s) if s.is_empty()), "{:?}", tokens[0].token_type);
    assert_eq!(tokens[1].token_type, TokenType::Identifier("name".into()));
}

#[test]
fn identifiers_numbers_and_punctuation_keep_their_positions() {
    // The source is built from its pieces, so where each token starts is known without asking the
    // lexer: the position after everything written before it.
    let pieces = [
        "alpha_1", "=", "beta", " ", "-2", ",", "(", "3.5", ")", "\n  ", "[", "gamma", "]", ";",
        " ", "name", "\t", "0.25", "\r\n", "#FF00AA", " ", "x-y", ",", "1_000", ".",
    ];
    let source: String = pieces.concat();
    let mut expected = Vec::new();
    let mut written = String::new();
    for piece in pieces {
        if !piece.trim().is_empty() {
            expected.push(position_after(written.as_bytes()));
        }
        written.push_str(piece);
    }
    let tokens = tokens_of_text(&source);
    let got: Vec<(usize, usize)> = tokens
        .iter()
        .filter(|t| t.token_type != TokenType::EndOfFile)
        .map(|t| (t.line, t.column))
        .collect();
    assert_eq!(got, expected, "{:?}", tokens.iter().map(|t| &t.token_type).collect::<Vec<_>>());
}
