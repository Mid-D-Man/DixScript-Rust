// ============================================================================
// NOTICE: Full documentation, design decisions, and fix history for this file
// live in docs/dixscript/compiler.md, section "tests/lexer_compact.rs"
// ============================================================================
//! `tokenize_compact().to_tokens()` returns what `tokenize()` returns.
//!
//! `tests/lexer_golden.rs` checks this on its whole input set. This file names the cases that the
//! compact scanner decides for itself, where a wrong decision would show up as a different token:
//! a number that starts with `0` (a hex or binary literal when an `x` or `b` follows, a decimal
//! otherwise), the largest integer it keeps compact, a word that is a keyword, a `{` that opens
//! a raw block or is a symbol, a `//` comment at the end of the input. Each case is compared
//! token by token (type, line, column and section), with the metadata, the call lists and the
//! lexical errors, under both error strategies and through both entry points.
//!
//! Small exhaustive sweeps follow: every string up to a length over an alphabet made of the
//! characters that decide those cases, alone and after the prefixes that change what the lexer
//! accepts (`@RAW(content -> `, `@QUICKFUNCS(`).

use dixscript::Compiler::Core::Config::operational_settings::ErrorHandlingStrategy;
use dixscript::Compiler::Core::Config::OperationalSettings;
use dixscript::Compiler::Core::Tokenizer::Tokenizer;
use dixscript::ErrorManager::ErrorManager;

/// Everything a run produces, as text that can be compared and printed.
struct Outcome {
    tokens: Vec<String>,
    other: String,
    errors: String,
}

fn run(input: &[u8], text: Option<&str>, strategy: ErrorHandlingStrategy, compact: bool) -> Outcome {
    let mut settings = OperationalSettings::default();
    settings.error_handling_strategy = strategy;
    let manager = ErrorManager::new_isolated_silent();
    manager.update_settings(settings.clone());
    let result = match (text, compact) {
        (None, false) => Tokenizer::new_with_error_manager_from_bytes(input, &settings, manager.clone()).tokenize(),
        (Some(text), false) => Tokenizer::new_with_error_manager(text, &settings, manager.clone()).tokenize(),
        (None, true) => Tokenizer::new_with_error_manager_from_bytes(input, &settings, manager.clone())
            .tokenize_compact()
            .to_tokens(),
        (Some(text), true) => Tokenizer::new_with_error_manager(text, &settings, manager.clone())
            .tokenize_compact()
            .to_tokens(),
    };
    let tokens = result
        .tokens
        .iter()
        .map(|t| format!("{:?} @{}:{} in {:?}", t.token_type, t.line, t.column, t.section))
        .collect();
    let other = format!("{:?}{:?}{:?}", result.metadata, result.prefixed_constructors, result.static_calls);
    let mut errors = String::new();
    for e in manager.get_lexical_errors() {
        errors.push_str(&format!(
            "{:?}|{}|{}|{}|{:?}|{:?};",
            e.error_type, e.message, e.line, e.column, e.suggestion, e.severity
        ));
    }
    errors.push_str(&format!("{}{}", manager.has_errors(), manager.should_terminate_parsing()));
    Outcome { tokens, other, errors }
}

fn assert_same(label: &str, input: &[u8]) {
    for strategy in [ErrorHandlingStrategy::Continue, ErrorHandlingStrategy::Halt] {
        let entry_points: Vec<Option<&str>> = match std::str::from_utf8(input) {
            Ok(text) => vec![None, Some(text)],
            Err(_) => vec![None],
        };
        for text in entry_points {
            let rich = run(input, text, strategy, false);
            let compact = run(input, text, strategy, true);
            let shown = String::from_utf8_lossy(input);
            if let Some(at) = (0..rich.tokens.len().max(compact.tokens.len()))
                .find(|&i| rich.tokens.get(i) != compact.tokens.get(i))
            {
                panic!(
                    "{} {:?} ({:?}, {}): first difference at token {}\n  tokenize: {:?}\n  compact:  {:?}",
                    label,
                    shown,
                    strategy,
                    if text.is_some() { "text" } else { "bytes" },
                    at,
                    rich.tokens.get(at),
                    compact.tokens.get(at)
                );
            }
            assert_eq!(rich.other, compact.other, "{} {:?}: metadata or call lists differ", label, shown);
            assert_eq!(rich.errors, compact.errors, "{} {:?}: lexical errors differ", label, shown);
        }
    }
}

fn assert_all(label: &str, inputs: &[&str]) {
    for input in inputs {
        assert_same(label, input.as_bytes());
    }
}

#[test]
fn numbers_that_start_with_zero() {
    assert_all(
        "zero",
        &[
            "0", "00", "007", "0.5", "0.", "0.e", "0e5", "0E+3", "0e", "-0", "-0.5", "0_1", "0f", "0.5f",
            "0L", "0l", "0.0", "00.5", "0.50", "0,5", "0)", "x = 0\ny = 0.25",
            // a hex or binary literal when an x or b follows, in either case
            "0x", "0X", "0x1F", "0X1f", "0xg", "0x_", "0xFFFFFFFFFF", "0b", "0B", "0b1", "0B10", "0b2",
            "0b_", "0bx", "0xb", "0b0x1",
        ],
    );
}

#[test]
fn how_many_digits_stay_compact() {
    assert_all(
        "digits",
        &[
            "1", "12", "123456789", "999999999", "-999999999", "1234567890", "2147483647", "2147483648",
            "-2147483648", "-2147483649", "9999999999", "99999999999999999999", "123456789.5", "1234567890.5",
            "1.5", "-1.5", "1.5.2", "1..2", "1.e5", "1e5", "1e+5", "1e-5", "1E5", "1e", "1e+", "12ab", "1_000",
            "1_000_000", "1__0", "_1", "1.5f", "1.5F", "15L", "15l", "1.5d", "1.5D", "- 1", "-a", "--1", "-.5",
        ],
    );
}

#[test]
fn words_and_keywords() {
    assert_all(
        "words",
        &[
            "if", "or", "and", "not", "int", "hex", "chk", "let", "mut", "any", "true", "false", "null", "else",
            "elif", "then", "enum", "date", "bool", "blob", "miss", "from", "long", "float", "tuple", "regex",
            "array", "const", "string", "double", "object", "return", "global", "verify", "timestamp",
            "from_cloud", "iff", "ifs", "tru", "truee", "False", "TRUE", "from_clouds", "timestamps", "_if",
            "if_", "if-x", "a-b", "a-b-c", "a--b", "a-", "-a", "x1", "x_1", "_", "__", "é", "aé", "if é",
            // a dash joins two words, but not a word and a number
            "a-1", "a-b1", "a-_b", "a-", "a-b-", "x-y-z", "if-else", "a - b", "a -b", "a- b",
        ],
    );
    // ... and not in a QuickFuncs body, where `-` is subtraction
    assert_all(
        "quickfuncs hyphen",
        &[
            "@QUICKFUNCS(\n  ~f() { a-b }\n)", "@QUICKFUNCS(\n  ~f() { a-b-c }\n)", "@QUICKFUNCS(\n  ~f() { a - b }\n)",
            "@QUICKFUNCS(a-b)", "@QUICKFUNCS(\n  ~f() { return x-1 }\n)", "@DATA(\n  a-b = 1\n)",
        ],
    );
}

#[test]
fn strings_and_comments() {
    assert_all(
        "strings",
        &[
            "\"\"", "''", "\"a\"", "'a'", "\"a b\"", "\"a\\\"", "\"\\n\"", "\"a\\nb\"", "\"a\\\\\"", "\"a\nb\"",
            "'a\nb'", "\"unterminated", "'unterminated", "\"a\" \"b\"", "\"a\"\"b\"", "$\"x {y}\"", "$\"x\"",
            "`raw`", "`raw\nraw`", "`", "\"é\"", "'é'", "\"\u{1F600}\"",
        ],
    );
    assert_all(
        "comments",
        &[
            "//", "// c", "// c\n", "// c\nx", "///", "//// c", "// c\r\nx", "x // c", "x // c\ny", "x //",
            "/* c */", "/* c\nc */ x", "/* unterminated", "/**/", "/ /", "/", "a / b", "a // b / c",
            "// é", "//\n//\n//",
        ],
    );
}

#[test]
fn braces_in_and_out_of_raw_blocks() {
    assert_all(
        "braces",
        &[
            "{", "}", "{}", "{ }", "{{", "}{", "a { b }", "x = { 1, 2 }", "@DATA(\n  x = {\n  }\n)",
            "@RAW(\n  content -> { a }\n)", "@RAW(\n  content -> { a { b } c }\n)", "@RAW(\n  content -> {}\n)",
            "@RAW(\n  content -> /* c */ { a }\n)", "@RAW(\n  content -> // c\n { a }\n)",
            "@RAW(\n  other -> { a }\n)", "@RAW(\n  content = { a }\n)", "@RAW(\n  content -> x { a }\n)",
            "@RAW(\n  content -> { a\n)", "@RAW(\n  content -> { a } b { c }\n)", "{ @RAW( content -> { a } ) }",
            "@QUICKFUNCS(\n  ~f() { return { x = 1 } }\n)", "@CONFIG(\n  a -> { b }\n)",
        ],
    );
}

#[test]
fn sections_whitespace_and_odd_bytes() {
    assert_all(
        "misc",
        &[
            "", " ", "\n", "\t", "\r\n", "\r", "  \n  \n", "@", "@CONFIG(", "@CONFIG(\n  v -> 1\n)", "@DATA(\n x = 1\n)",
            "@UNKNOWN(", "@ CONFIG(", "# c", "#fff", "#FF00AA", "#xyz", "#", "$", "$x", "x\u{0}y", "x\u{c}y", "é",
            "a\u{1F600}b", "\u{7f}", "x\u{7f}y", "x\u{7f}", "\u{1}", "\u{1f}", "\u{80}", "b:(", "b:(01)", "t:(", "r:(", "a :: b", "a -> b", "a => b",
        ],
    );
    // Bytes that are not UTF-8 go through the bytes entry point only.
    for input in [
        &b"\xff"[..], b"a\xffb", b"\"\xff\"", b"// \xff\nx", b"0\xff", b"1.5\xff", b"x\xc3", b"\xc3\x28", b"{\xff",
    ] {
        assert_same("invalid utf-8", input);
    }
}

#[test]
fn every_operator_of_two_and_three_characters() {
    let chars: Vec<char> = "+-*/%=<>!&|^~:.?".chars().collect();
    let mut inputs: Vec<String> = Vec::new();
    for a in &chars {
        for b in &chars {
            inputs.push(format!("x {}{} y", a, b));
            for c in &chars {
                inputs.push(format!("x {}{}{} y", a, b, c));
            }
        }
    }
    for input in &inputs {
        assert_same("operators", input.as_bytes());
    }
}

/// Every string up to `max_len` over `alphabet`, after `prefix`.
fn sweep(prefix: &str, alphabet: &[&str], max_len: usize) {
    let mut stack: Vec<String> = vec![String::new()];
    let mut next: Vec<String> = Vec::new();
    for _ in 0..max_len {
        next.clear();
        for base in &stack {
            for piece in alphabet {
                let candidate = format!("{}{}", base, piece);
                assert_same("sweep", format!("{}{}", prefix, candidate).as_bytes());
                next.push(candidate);
            }
        }
        std::mem::swap(&mut stack, &mut next);
    }
}

#[test]
fn every_short_string_over_the_characters_that_decide_the_cases() {
    let alphabet = [
        "0", "1", "9", "x", "b", "e", ".", "-", "+", "_", "f", "L", "\"", "'", "{", "}", "@", "#", "/", "\n", " ", "a",
        "i", "t", "r", "u", "`", "$", ":", "(", ")",
    ];
    // Length 3 over 31 pieces is about 30,000 strings; the prefixes change what the lexer accepts.
    sweep("", &alphabet, 3);
    sweep("@RAW(content -> ", &alphabet, 2);
    sweep("@QUICKFUNCS(", &alphabet, 2);
    sweep("@DATA(\n  v = ", &alphabet, 2);
}
