// ============================================================================
// NOTICE: Full documentation, design decisions, and fix history for this file
// live in docs/dixscript/compiler.md, section "tests/lexer_compact.rs"
// ============================================================================
//! `tokenize_compact().to_tokens()` returns what `tokenize()` returns.
//!
//! `tests/lexer_golden.rs` checks this on its whole input set. This file names the cases that the
//! compact scanner decides for itself, where a wrong decision would show up as a different token:
//! a number that starts with `0` (a hex or binary literal when an `x` or `b` follows, a decimal
//! otherwise), a string with escapes (where the text is built from the span by `to_tokens`), the
//! largest integer it keeps compact, a word that is a keyword, a `{` that opens
//! a raw block or is a symbol, a `//` comment at the end of the input. Each case is compared
//! token by token (type, line, column and section), with the metadata, the call lists and the
//! lexical errors, under both error strategies and through both entry points.
//!
//! Small exhaustive sweeps follow: every string up to a length over an alphabet made of the
//! characters that decide those cases, alone and after the prefixes that change what the lexer
//! accepts (`@RAW(content -> `, `@QUICKFUNCS(`).

use dixscript::Compiler::Core::Config::operational_settings::ErrorHandlingStrategy;
use dixscript::Compiler::Core::Config::OperationalSettings;
use dixscript::Compiler::Core::Tokenizer::{RawKind, TokenType, Tokenizer};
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

/// Dates, floats, colors, long digit runs and operators that take the fast paths, next
/// to shapes that must not.
#[test]
fn fast_literal_and_operator_paths() {
    assert_all("dates", &[
        "2025-01-07", "2025-01-07 x", "2025-01-07,", "2025-01-077", "2025-1-7", "20250-01-07", "2025-01",
        "2025-01-07-08", "2025-01-07T08:30:00Z", "2025-01-07T08:30:00Zx", "2025-01-07T08:30:00+01:00",
        "2025-01-07T08:30:00", "2025-01-07T08:30:00.5Z", "2025-01-07T8:30:00Z", "2025-01-07Tx",
    ]);
    assert_all("floats", &["1.5f", "1.5F", "1.5fx", "12f", "-2.0f", "1234567890f", "1_000f", "1.f", ".5f", "2f5", "0f"]);
    assert_all("colors and radix", &["#FF0007", "#FF0007 x", "#FF0007,", "#FF0007_", "#FF000 x", "#ff0007aa", "#FF0007AAB", "#12", "#", "0x1F", "0b101", "0x", "0b2"]);
    assert_all("long digit runs", &[
        "12345678", "123456789", "1234567.12345678", "12345678.123456789012", "99999999999999999999", "12345678x",
    ]);
    assert_all("operators", &[
        "= == != <= >= && || -> :: ++ -- ** **= <<= >>= >_< => %% %& &% x", "+ - * / % ^ & | < > ! ? . ~",
        "a=b", "x+=1", "a<-1", "<<=", ">>", "a:(b)", "::=",
    ]);
}

/// Lines count `\n`; columns count bytes since the last one, starting at 1. Every mix of
/// seven pieces from letters, blanks and line breaks, plus long indents, in both scanners.
#[test]
fn line_breaks_and_indentation_keep_lines_and_columns() {
    const PIECES: [&str; 5] = ["a", " ", "\n", "\r", "\t"];
    let mut inputs: Vec<String> = (0..5usize.pow(7))
        .map(|mut n| {
            (0..7).map(|_| { let piece = PIECES[n % 5]; n /= 5; piece }).collect()
        })
        .collect();
    // Longer than the unrolled scan (8) and the SIMD threshold (16).
    for n in [7, 8, 9, 15, 16, 17, 40] {
        inputs.push(format!("a\n{}a", " ".repeat(n)));
        inputs.push(format!("a\r\n\r\n{}\ta", " ".repeat(n)));
        inputs.push(format!("a\n\n\n{}\r  a", "\t".repeat(n)));
    }
    let settings = OperationalSettings::default();
    for input in &inputs {
        let bytes = input.as_bytes();
        let want: Vec<(usize, usize)> = (0..bytes.len())
            .filter(|&i| bytes[i] == b'a' && (i == 0 || bytes[i - 1] != b'a'))
            .map(|i| {
                let line = 1 + bytes[..i].iter().filter(|&&b| b == b'\n').count();
                let column = i + 1 - bytes[..i].iter().rposition(|&b| b == b'\n').map_or(0, |at| at + 1);
                (line, column)
            })
            .collect();
        for (scanner, result) in [
            ("full", Tokenizer::new(input, &settings).tokenize()),
            ("compact", Tokenizer::new(input, &settings).tokenize_compact().to_tokens()),
        ] {
            let got: Vec<(usize, usize)> = result
                .tokens
                .iter()
                .filter(|t| matches!(t.token_type, TokenType::Identifier(_)))
                .map(|t| (t.line, t.column))
                .collect();
            assert_eq!(got, want, "{scanner} scanner on {input:?}");
        }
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
fn strings_with_escapes() {
    assert_all(
        "escapes",
        &[
            r#""a\nb""#, r#""\n""#, r#""\\""#, r#""\"""#, r#"'\''"#, r#"'a\'b'"#, r#""\t\r\0""#, r#""\{\}""#,
            r#""\q""#, r#""\ ""#, r#"'\n'"#, r#"'\"'"#, r#""\'""#, r#""a\\\\b""#, r#""\\\"""#, r#""\\\"\\""#,
            // the backslash and the byte after it are one unit, whatever the byte is (a newline, a quote)
            "\"a\\\nb\"", "'a\\\nb'", "\"\\\n\"", "\"a\\\nb\\\nc\"\nx",
            // an escaped quote with nothing after it, a backslash at the very end, a newline before the end
            "\"\\\"", "\"\\", "'\\", "\\", "\"a\\\"b", "\"a\\nb", "\"a\\nb\nc\"", "'a\\n\n'", "\"\\\\\"\"",
            // the byte after a backslash is cast to a char; a lead byte of a multibyte char leaves its
            // continuation bytes in the next piece, and a piece that is not valid UTF-8 is the empty string
            "\"\\é\"", "\"\\é abc\"", "\"é\\é\"", "'\\\u{1F600}x'", "\"a\\\u{1F600}\"", "\"\\\\é\"", "\"é\\n\u{1F600}\"",
            // two in a row, and what follows them: line and column after an escaped string
            "\"a\\nb\" \"c\\td\"", "\"a\\nb\"\"c\\td\"", "x = \"a\\nb\"\ny = 'c\\td'\nz = 1", "\"a\\nb\" // c\nx",
            "\"a\\\nb\" x", "\"a\\\nb\"\nx", "@DATA(\n  a = \"x\\ty\"\n  b = 'q\\'r'\n)",
            "@QUICKFUNCS(\n  ~f() { return \"a\\nb\" }\n)", "@RAW(\n  content -> \"a\\nb\"\n)", "$\"a\\n{b}\"",
            "@CONFIG(\n  v -> \"a\\\\b\"\n)", "`a\\nb`", "\"a\\\"b\\\"c\"", "'a\\'b\\'c'",
        ],
    );
    // Bytes that are not UTF-8, near an escape: bytes entry point only.
    for input in [
        &b"\"\\\xff\""[..], b"\"\\\xc3\xa9\"", b"\"\xff\\n\"", b"\"a\\n\xff\"", b"\"\\\xc3\"", b"'\\\xa9x'",
        b"\"\xc3\\\xa9\"", b"\"\xff\\\xff\"", b"\"\\\\\xff\"", b"\"\\\xff", b"\"a\\n\xc3\xa9\\t\"",
    ] {
        assert_same("escapes, invalid utf-8", input);
    }
}

/// Every string of up to `max_len` bytes over `alphabet`, after `prefix`.
fn sweep_bytes(prefix: &[u8], alphabet: &[u8], max_len: usize) {
    let mut stack: Vec<Vec<u8>> = vec![Vec::new()];
    let mut next: Vec<Vec<u8>> = Vec::new();
    for _ in 0..max_len {
        next.clear();
        for base in &stack {
            for &byte in alphabet {
                let mut candidate = base.clone();
                candidate.push(byte);
                let mut input = prefix.to_vec();
                input.extend_from_slice(&candidate);
                assert_same("byte sweep", &input);
                next.push(candidate);
            }
        }
        std::mem::swap(&mut stack, &mut next);
    }
}

#[test]
fn every_short_string_literal_over_the_bytes_that_decide_escapes() {
    // quote, backslash, newline, a letter that is an escape (`n`), one that is not (`q`), and the two
    // bytes of a two-byte char and a byte that is no UTF-8 at all.
    let alphabet = [b'"', b'\'', b'\\', b'\n', b'n', b'q', 0xC3, 0xA9, 0xFF];
    sweep_bytes(b"\"", &alphabet, 5);
    sweep_bytes(b"'", &alphabet, 5);
    sweep_bytes(b"x ", &alphabet, 4);
}

/// `string_value` is the text of the token `tokenize` builds, for every string token of the stream.
#[test]
fn string_value_is_the_text_of_the_full_scanners_token() {
    let inputs = [
        "\"plain\" 'plain' \"\" ''", "\"a\\nb\" 'c\\td' \"\\\\\" '\\''", "\"\\é\" \"é\\é\" 'x\\\u{1F600}y'",
        "\"a\\\nb\"", "\"a\\\"b\" \"\\\"\" \"\\{x\\}\"", "x = \"\\u\" \"\\0\" \"\\r\\n\"",
    ];
    for input in inputs {
        let settings = OperationalSettings::default();
        let rich = Tokenizer::new_with_error_manager(input, &settings, ErrorManager::new_isolated_silent()).tokenize();
        let compact = Tokenizer::new_with_error_manager(input, &settings, ErrorManager::new_isolated_silent())
            .tokenize_compact();
        assert_eq!(rich.tokens.len(), compact.tokens.len(), "{:?}: token counts differ", input);
        let mut checked = 0;
        for (raw, full) in compact.tokens.iter().zip(&rich.tokens) {
            let expected = match &full.token_type {
                TokenType::String(text) | TokenType::StringSingle(text) => text,
                _ => continue,
            };
            if raw.kind == RawKind::Rich { continue; }
            assert_eq!(&*compact.string_value(raw), &**expected, "{:?}: string_value differs", input);
            checked += 1;
        }
        assert!(checked > 0, "{:?}: no string token was compact", input);
    }
    // The kinds: a string with an escape is not a plain one, and the span is the raw text.
    let settings = OperationalSettings::default();
    let compact = Tokenizer::new_with_error_manager("\"a\\nb\" 'c' 'd\\'e' \"f\"", &settings, ErrorManager::new_isolated_silent())
        .tokenize_compact();
    let kinds: Vec<RawKind> = compact.tokens.iter().map(|t| t.kind).collect();
    assert_eq!(
        kinds,
        [RawKind::StringEscaped, RawKind::StringSingle, RawKind::StringSingleEscaped, RawKind::String, RawKind::Eof]
    );
    assert_eq!(compact.text_of(&compact.tokens[0]), "a\\nb");
    assert_eq!(&*compact.string_value(&compact.tokens[0]), "a\nb");
    assert_eq!(&*compact.string_value(&compact.tokens[3]), "f");
}

/// The scanner never ends a span right after a backslash, but the fields of a token are public:
/// a span that does is read as far as it goes and not past it.
#[test]
fn a_span_that_ends_in_a_backslash_is_not_read_past() {
    let settings = OperationalSettings::default();
    let mut compact = Tokenizer::new_with_error_manager("\"a\\nb\"", &settings, ErrorManager::new_isolated_silent())
        .tokenize_compact();
    assert_eq!(compact.tokens[0].kind, RawKind::StringEscaped);
    // the span is `a\n` (3 bytes from the start); cut it after the backslash
    compact.tokens[0].end = compact.tokens[0].start + 2;
    assert_eq!(&*compact.string_value(&compact.tokens[0]), "a\\");
}

#[test]
fn floats_with_a_suffix_and_numbers_with_an_exponent() {
    assert_all(
        "floats and exponents",
        &[
            "1f", "1F", "1.5f", "1.5F", "0f", "0.0f", "-1f", "-1.5F", "1e5", "1E5", "1e+5", "1e-5", "1.5e3",
            "1.5E-3", "-1e5", "-1.5e-5", "0e0", "1e5f", "1.5e3F", "-1e5f",
            // an exponent with no digit, and what goes on after the exponent
            "1e", "1e+", "1e-", "1ex", "1e+x", "1E", "1.5e", "1e5_0", "1e5_", "1e5-3", "1e5-", "1e5+3", "1e5+",
            "1e5.3", "1e5e5", "1e5E", "1_0e5", "1_0f", "1.5_0f", "1.e5", "1.f", "1.5.5e3", "1.5.5f", "1..5f",
            // sizes: more digits than an integer holds, a value that overflows
            "12345678901f", "1234567890123456789012f", "99999999999999999999e5", "1e999", "1e999f", "1e-999",
            "0.000000000000001e-300f",
            // what follows the suffix, and the other suffixes and prefixes
            "1f32", "1fx", "1false", "1else", "1f_", "1.5fx", "1fF", "1ff", "5L", "5e3L", "5l", "1.5L", "0x1f",
            "0X1f", "0b1f", "0B1", "0xf", "0X1e5", "0e", "-e5", "- 1e5", "1 e5", "1 f", "1\nf", "1e5\nx", "-1",
            "-1-2", "-1-2-3", "--1f", "-1.5.5", "1e5f-1", "1e5f_",
            // in context: line and column after them, and every kind of section
            "x = 1.5f\ny = 2e3\nz = 3F", "@DATA(\n  a = 1f\n  b = 2.5e-3\n  c = 1E5f\n)",
            "@QUICKFUNCS(\n  ~f() { return 1e5 + 2f }\n)", "@RAW(\n  content -> 1e5\n)", "@CONFIG(\n  v = 1e5\n)",
            "a=1f-2f", "[1f,2e3,3.5F]", "1f\n1e5\n  2f", "(1e5)", "1e5)", "1e5,2e5", "1e5;",
        ],
    );
    for input in [&b"1f\xff"[..], b"1e5\xc3\xa9", b"1.5e\xff", b"-1f\xc3", b"1e5\xff1"] {
        assert_same("floats and exponents, invalid utf-8", input);
    }
}

#[test]
fn dates_and_timestamps() {
    assert_all(
        "dates",
        &[
            "2024-01-15", "2024-1-5", "1-2-3", "0-0-0", "5-3", "5-3-", "5-", "5--3", "2024--01", "2024-01-",
            "2024-01--15", "-2024-01-15", "-1-2-3", "2024-01-15-", "2024-01-15-1", "2024-01-15x", "2024-01-15_",
            "2024-01-15_1", "2024-01-15.5", "2024-01-15e5", "2024-01-15f", "2024-01-15L", "2024-01-15 2024-01-16",
            "2024-01-15\n2024-01-16", "1.5-2-3", "1e5-2-3", "1_0-2-3", "1-2_0-3", "1f-2-3",
            "12345678901234567890-1-1",
        ],
    );
    assert_all(
        "timestamps",
        &[
            "2024-01-15T10:30:00", "2024-01-15T10:30:00Z", "2024-01-15T10:30:00ZZ", "2024-01-15T10:30:00Zx",
            "2024-01-15T10:30:00Z\n", "2024-01-15T10:30:00.123Z", "2024-01-15T10:30:00.123",
            "2024-01-15T10:30:00.Z", "2024-01-15T10:30:00.", "2024-01-15T10:30:00.x",
            "2024-01-15T10:30:00.123.456", "2024-01-15T10:30:00.123.", "2024-01-15T10:30:00+01:00",
            "2024-01-15T10:30:00-05:30", "2024-01-15T10:30:00.5+01:00", "2024-01-15T10:30:00+01:00:00",
            "2024-01-15T10:30:00+01:00+", "2024-01-15T10:30:00+01:00-", "2024-01-15T10:30:00+01:00Z",
            "2024-01-15T10:30:00+01:00T", "2024-01-15T10:30:00+01:00.", "2024-01-15T10:30:00+01:00x",
            "2024-01-15T10:30:00+0100", "2024-01-15T10:30:00+01", "2024-01-15T10:30:00+", "2024-01-15T10:30:00+:",
            "2024-01-15T10:30:00+01:", "2024-01-15T10:30:00+01:00 x", "2024-01-15T10:30:00+01:001",
            "2024-01-15T", "2024-01-15T10", "2024-01-15T10:30", "2024-01-15T10:30:", "2024-01-15T10:30:00:",
            "2024-01-15T10:30:00:00", "2024-01-15T10:30:00T", "2024-01-15T10:30:00T10", "2024-01-15Tuesday",
            "2024-01-15T1:2:3", "2024-01-15T::", "2024-01-15T10:30:00e5", "2024-01-15T10:30:00_",
            "2024-01-15T10:30:00f", "2024-01-15T10:30:00Z2024-01-16",
            "2024-01-15T10:30:00 2024-01-16T11:31:01Z", "1-2-3T4:5:6", "1-2-3T4:5:6-7:8",
            "@DATA(\n  d = 2024-01-15\n  t = 2024-01-15T10:30:00Z\n)",
            "x = 2024-01-15T10:30:00.123+01:00\ny = 1", "@QUICKFUNCS(\n  ~f() { return 2024-01-15 }\n)",
        ],
    );
    for input in [&b"2024-01-15\xff"[..], b"2024-01-15T10:30:00\xffZ", b"2024-01-15T10:\xc3\xa9", b"1-2\xff-3"] {
        assert_same("dates, invalid utf-8", input);
    }
}

#[test]
fn hex_colors() {
    assert_all(
        "hex colors",
        &[
            "#", "#f", "#ff", "#fff", "#FFFFFF", "#ffffff", "#12345678", "#123456789", "#1234567890",
            "#12345678901234", "#ggg", "#abcg", "#fffg", "#xyz", "# a", "#\n", "#fff#000", "#fff #000",
            "x = #ff00ff", "#0f0 // c", "#\u{e9}", "#f\u{e9}", "#fff\u{1F600}", "a#fff", "a #fff", "(#fff)",
            "[#fff,#000]", "@DATA(\n  c = #ff00ff\n  d = #12345678\n)",
            "@QUICKFUNCS(\n  ~f() { return #fff }\n)", "@RAW(\n  content -> #fff\n)", "#12345678a", "#1234567",
            "#E", "#e5", "#1\n#2", "#1\r\n#2",
        ],
    );
    for input in [&b"#\xff"[..], b"#f\xc3", b"#12345678\xff", b"x #a\xc3\xa9b"] {
        assert_same("hex colors, invalid utf-8", input);
    }
}

/// Every sequence of up to `max_len` pieces over `pieces`, after `prefix`.
fn sweep_pieces(prefix: &str, pieces: &[&str], max_len: usize) {
    let mut stack: Vec<String> = vec![String::new()];
    let mut next: Vec<String> = Vec::new();
    for _ in 0..max_len {
        next.clear();
        for base in &stack {
            for piece in pieces {
                let candidate = format!("{}{}", base, piece);
                assert_same("piece sweep", format!("{}{}", prefix, candidate).as_bytes());
                next.push(candidate);
            }
        }
        std::mem::swap(&mut stack, &mut next);
    }
}

#[test]
fn every_short_number_form() {
    // the bytes that continue a number or end one (a dot, an exponent, a suffix, an underscore, a sign)
    let pieces = ["1", ".", "e", "E", "f", "_", "-", "+", "x"];
    for prefix in ["1", "-1", "0", "1.5"] {
        sweep_pieces(prefix, &pieces, 5);
    }
}

#[test]
fn every_short_date_and_timestamp_form() {
    let pieces = ["T1:1:1", "T", "1", ":", ".", "Z", "+", "-", "x", "_", "e"];
    sweep_pieces("1-1-1", &pieces, 5);
    sweep_pieces("1-1", &pieces, 4);
    sweep_pieces("1-1-1T1:1:1", &["1", ":", ".", "Z", "+", "-", "T"], 6);
    sweep_pieces("1-1-1T1:1:1-1:1", &["1", ":", ".", "Z", "+", "-", "T", "x"], 5);
}

#[test]
fn every_short_hex_color() {
    sweep_bytes(b"#", &[b'0', b'a', b'F', b'g', b'#', b' ', b'\n', b'/'], 5);
    // the digit count at which a color ends: the `#` and eight hex digits
    for digits in 0..14 {
        let input = format!("#{}", "a".repeat(digits));
        assert_same("hex color length", input.as_bytes());
        assert_same("hex color length, then more", format!("{} x", input).as_bytes());
    }
}

/// The new kinds, and what their spans are.
#[test]
fn the_number_date_and_color_forms_are_compact_and_their_spans_are_what_they_say() {
    let settings = OperationalSettings::default();
    let compact = Tokenizer::new_with_error_manager(
        "1f 1.5F -2e5 1.5E-3 3e2f 2024-01-15 2024-01-15T10:30:00.5+01:00 2024-01-15T10:30:00Z #ff00ff 7",
        &settings,
        ErrorManager::new_isolated_silent(),
    )
    .tokenize_compact();
    let kinds: Vec<RawKind> = compact.tokens.iter().map(|t| t.kind).collect();
    assert_eq!(
        kinds,
        [
            RawKind::Float, RawKind::Float, RawKind::ScientificNotation, RawKind::ScientificNotation,
            RawKind::Float, RawKind::Date, RawKind::Timestamp, RawKind::Timestamp, RawKind::HexColor,
            RawKind::Integer, RawKind::Eof,
        ]
    );
    let texts: Vec<&str> = compact.tokens.iter().map(|t| compact.text_of(t)).collect();
    // the suffix is not in the span of a float
    assert_eq!(
        &texts[..10],
        ["1", "1.5", "-2e5", "1.5E-3", "3e2", "2024-01-15", "2024-01-15T10:30:00.5+01:00", "2024-01-15T10:30:00Z",
         "#ff00ff", "7"]
    );
    // a float's suffix counts in the column: the next token starts after it
    assert_eq!(compact.tokens[1].column, 4);
    assert_eq!(compact.tokens[2].column, 9);
    // none of those is a stored token
    let tokens = compact.to_tokens().tokens;
    assert_eq!(tokens[0].token_type, TokenType::Float(1.0));
    assert_eq!(tokens[2].token_type, TokenType::ScientificNotation(-2e5));
    assert_eq!(tokens[8].token_type, TokenType::HexColor("#ff00ff".to_string()));
}

#[test]
fn block_comments() {
    assert_all(
        "block comments",
        &[
            "/**/", "/* */", "/*a*/", "/*a\nb*/", "/*\n*/", "/*\n\n\n*/ x", "/*/", "/*/ */", "/**/*/", "/* * / */",
            "/* // */", "/* /* */ */", "/*", "/* unterminated", "/*\n unterminated", "/* a */ /* b */",
            "x /* c */ y", "/* \u{e9} */", "/*\u{e9}*/", "/*\u{1F600}*/", "a/*b*/c", "1/*c*/2", "// x /* y\n*/",
            "/* x\r\ny */", "/*\r\n*/", "/*\n*/\n/*\n*/", "x = 1 /* c\n d */ y = 2\nz", "a /*\n*/ /*\n*/ b",
            "/***/", "/****/", "/*a**/", "/**a*/", "/*/*/", "/* */ */", "*/ /* */", "/ * */", "/* * /",
            "@DATA(\n /* c */\n a = 1\n)", "@QUICKFUNCS(\n /* c\n d */ ~f() {}\n)", "@RAW(\n /* c */ content -> x\n)",
            "@CONFIG(\n /*c*/\n)", "@IMPORTS(\n /* c */\n)", "x /* c */\n\n/* d */ y", "/*a\n\nb\n\nc*/ z",
            "/* c */1.5f", "/* c */ 2024-01-15", "/* c */\"a\\nb\"", "1 /* c */ -2",
        ],
    );
    for input in [&b"/*\xff*/"[..], b"/* \xc3 */", b"/*\xc3\xa9", b"/*\xff", b"x/*\n\xff\n*/", b"/*a\xc3\n\xa9*/"] {
        assert_same("block comments, invalid utf-8", input);
    }
}

#[test]
fn backtick_strings() {
    assert_all(
        "backtick strings",
        &[
            "`", "``", "`a`", "`a\nb`", "`\n`", "`\n\n`x", "`a\\nb`", "`a\"b'c`", "`\u{e9}`", "`a", "x = `a b`",
            "x = `a\nb`\ny = 2", "`a``b`", "`a` `b`", "`a`b`", "`\r\n`", "`{`", "`$\"a\"`", "`\\`", "`\\``",
            "`/* x */`", "`// x`", "`a\n\nb\n`z", "`\n`\n`\n`", "``` `", "x`a`y",
            "@DATA(\n  s = `a\nb`\n  t = 1\n)", "@QUICKFUNCS(\n  ~f() { return `a` }\n)", "@RAW(\n  content -> `x`\n)",
            "@CONFIG(\n  v = `a b`\n)", "@IMPORTS(\n  `a`\n)", "`a\nb\nc` `d\ne`", "1 `a` 2",
        ],
    );
    for input in [&b"`\xff`"[..], b"`\xc3`", b"`a\xc3\xa9\xff`", b"`a\xff", b"x`\n\xff\n`y", b"`\xc3\n\xa9`"] {
        assert_same("backtick strings, invalid utf-8", input);
    }
}

#[test]
fn interpolated_strings() {
    let cases = [
        "$\"a\"", "$\"\"", "$\"x {y} z\"", "$\"{\"", "$\"{}\"", "$\"}\"", "$\"{{}}\"", "$\"{a\"b\"}\"", "$\"{a}b\"",
        "$\"a\\\"b\"", "$\"a\\nb\"", "$\"a\\{b\"", "$\"a\\\\\"", "$\"\\", "$\"a\\", "$\"a", "$\"a{", "$\"a{b\"",
        "$\"{\"x\"}\"", "$\"a\nb\"", "$\"a{\nb}\nc\"x", "$\"\u{e9}\"", "$\"\u{e9}\\\u{e9}\"", "$\"\\\u{e9}\"",
        "$'a'", "$'a\"b'", "$'{'}'", "$ \"a\"", "$", "$\"", "$'", "$a", "$\"}}\"", "$\"}{\"", "$\"{}}\"x",
        "$\"a\\\nb\"", "$\"\\\n\"", "$\"{\\\"}\"", "$\"{\\\"}\" y", "$\"a\" $\"b\"", "$\"a\"$\"b\"", "$\"a\"\n$\"b\"",
        "$\"\r\n\"", "$\"\u{1F600}{x}\"", "$\"\\q\\0\\r\\t\"", "$\"{a{b}c}\"", "$\"{a{b\"", "$\"a\\\"", "$\"a}\"",
    ];
    // the section decides: only QuickFuncs, Imports and DLM allow a `$` string
    for section in ["", "@QUICKFUNCS(\n  ", "@IMPORTS(\n  ", "@DLM(\n  ", "@DATA(\n  ", "@CONFIG(\n  ", "@RAW(\n  ", "@ENUMS(\n  "] {
        let inputs: Vec<String> = cases.iter().map(|c| format!("{}{}", section, c)).collect();
        let refs: Vec<&str> = inputs.iter().map(|c| c.as_str()).collect();
        assert_all("interpolated strings", &refs);
    }
    assert_all(
        "interpolated strings, in context",
        &[
            "@QUICKFUNCS(\n  ~f() { return $\"x {y} z\" }\n  ~g() { return $'a\\n{b}' + 1 }\n)",
            "@QUICKFUNCS(\n  $\"a\\nb\" 1.5f 2024-01-15 #fff /* c */ `d`\n  x\n)",
            "@IMPORTS(\n  $\"a/{b}\"\n  c\n)", "@QUICKFUNCS(\n  x = $\"a\"\n  y = $\"b\"\n)",
            "@DATA(\n  a = 1\n)\n@QUICKFUNCS(\n  $\"a\"\n)\n@DATA(\n  $\"b\"\n)",
        ],
    );
    for input in [
        &b"@QUICKFUNCS(\n $\"\xff\"\n)"[..], b"@QUICKFUNCS(\n $\"a\xc3\xa9\"", b"@QUICKFUNCS(\n $\"\\\xff\"",
        b"@QUICKFUNCS(\n $'{\xc3}'", b"@QUICKFUNCS(\n $\"a\xff", b"@QUICKFUNCS(\n $\"\xc3\n\xa9\"",
    ] {
        assert_same("interpolated strings, invalid utf-8", input);
    }
}

#[test]
fn every_short_block_comment_backtick_and_interpolated_string() {
    sweep_bytes(b"/*", &[b'*', b'/', b'\n', b'a', b' ', 0xFF], 6);
    sweep_bytes(b"x/*", &[b'*', b'/', b'\n', b'a'], 5);
    sweep_bytes(b"`", &[b'`', b'\n', b'a', b'\\', b'"', 0xC3, 0xA9], 6);
    sweep_bytes(b"@QUICKFUNCS(\n$\"", &[b'"', b'{', b'}', b'\\', b'\n', b'a', 0xC3], 6);
    sweep_bytes(b"@QUICKFUNCS(\n$'", &[b'\'', b'"', b'{', b'}', b'\\', b'\n', 0xA9], 5);
    sweep_bytes(b"@DATA(\n$\"", &[b'"', b'{', b'\\', b'\n', b'a'], 4);
}

/// The kinds and spans of the three forms, and the text of an interpolated string.
#[test]
fn comments_backtick_and_interpolated_strings_are_compact_and_their_spans_are_what_they_say() {
    let settings = OperationalSettings::default();
    let compact = Tokenizer::new_with_error_manager(
        "/* c\n d */ `s\nt` // e\nx @QUICKFUNCS(\n  $\"a\\n{b}\\\"\" y\n)",
        &settings,
        ErrorManager::new_isolated_silent(),
    )
    .tokenize_compact();
    let kinds: Vec<RawKind> = compact.tokens.iter().map(|t| t.kind).collect();
    assert_eq!(
        kinds[..4],
        [RawKind::Comment, RawKind::String, RawKind::Comment, RawKind::Identifier]
    );
    assert_eq!(compact.text_of(&compact.tokens[0]), " c\n d ");
    assert_eq!(compact.text_of(&compact.tokens[1]), "s\nt");
    let interpolated = compact.tokens.iter().find(|t| t.kind == RawKind::InterpolatedString).expect("compact");
    assert_eq!(compact.text_of(interpolated), "a\\n{b}\\\"");
    assert_eq!(&*compact.string_value(interpolated), "a\n{b}\"");
    // a byte above 0x7F is the char of that value, not a UTF-8 sequence
    let compact = Tokenizer::new_with_error_manager(
        "@QUICKFUNCS(\n  $\"\u{e9}\"\n)",
        &settings,
        ErrorManager::new_isolated_silent(),
    )
    .tokenize_compact();
    let interpolated = compact.tokens.iter().find(|t| t.kind == RawKind::InterpolatedString).expect("compact");
    assert_eq!(&*compact.string_value(interpolated), "\u{c3}\u{a9}");
    // and a hand-made span that ends in a backslash is not read past
    let mut compact = Tokenizer::new_with_error_manager(
        "@QUICKFUNCS(\n  $\"a\\nb\"\n)",
        &settings,
        ErrorManager::new_isolated_silent(),
    )
    .tokenize_compact();
    let index = compact.tokens.iter().position(|t| t.kind == RawKind::InterpolatedString).expect("compact");
    assert_eq!(&*compact.string_value(&compact.tokens[index]), "a\nb");
    compact.tokens[index].end = compact.tokens[index].start + 2;
    assert_eq!(&*compact.string_value(&compact.tokens[index]), "a");
}

#[test]
fn hex_and_binary_numbers() {
    let long_binaries = [
        format!("0b{}", "1".repeat(31)),
        format!("0b1{}", "0".repeat(31)),
        format!("0b{}", "1".repeat(63)),
        format!("0b{}", "1".repeat(64)),
        format!("0b1{}", "0".repeat(63)),
        format!("0b{}L", "1".repeat(31)),
        format!("0b{}L", "1".repeat(64)),
    ];
    let named: Vec<&str> = vec![
        "0x0", "0x1", "0xFF", "0xff", "0XfF", "0x_", "0x", "0xG", "0xg1", "0x1g", "0xFFFFFFFF", "0x7FFFFFFF",
        "0x80000000", "0xFFFFFFFFFFFFFFFF", "0x7FFFFFFFFFFFFFFF", "0x8000000000000000", "0xFFL", "0xFFl",
        "0xFFLx", "0xFFL1", "0xFFL_", "0xFFLL", "0xF_F", "0x_F", "0xF_", "0xF__F", "0xDEADBEEF",
        "0xDEAD_BEEF", "0x1.5", "0x1e5", "0x1-2", "-0x1", "0xFF-1", "0xFFf", "0x0L", "0x00000000000000001",
        "0x 1", "0x\n1", "0xFF 0xEE", "0xFF,0xEE", "a=0xFF\nb=0x10", "0xL", "0x_L", "0xFF\u{e9}",
        "@DATA(\n  h = 0xFF\n  l = 0xFFL\n)", "@QUICKFUNCS(\n ~f() { return 0xFF + 0b11 }\n)",
        "0b0", "0b1", "0b101", "0B101", "0b", "0b2", "0b_", "0b1_0", "0b1__0", "0b_1", "0b1_", "0b1L", "0b1l",
        "0b1Lx", "0b1L1", "0b102", "0b1e5", "0b1.5", "0b1 0b0", "0b1,0b0", "x=0b1", "0bL", "0b_L", "0b1_L",
        "0b0000000000000000000000000000000000000000000000000000000000000001",
        // the line the fast check draws: 15 hex digits fit for sure, 16 are checked, with and
        // without `_` (a leading `_` or a run of `_` alone is never a fit-for-sure)
        "0x7FFFFFFFFFFFFFF", "0xFFFFFFFFFFFFFFF", "0x1000000000000000", "0x0FFFFFFFFFFFFFFF",
        "0xFFFF_FFFF_FFFF_FFFF", "0x7FFF_FFFF_FFFF_FFFF", "0x_FFFFFFFFFFFFFFFF", "0x_7FFFFFFFFFFFFFFF",
        "0xF_FFFFFFFFFFFFFFF", "0x__", "0x___F", "0x_0", "0x0_0", "0xF_FFFF_FFFF_FFFF", "0xF_FFFF_FFFF_FFFFL",
        "0x7FFFFFFFFFFFFFFL", "0x7FFFFFFFFFFFFFFFL", "0x8000000000000000L", "0xdeadBEEFcafeF00d",
    ];
    let edge_binaries = [
        format!("0b{}", "1".repeat(62)),
        format!("0b{}", "1".repeat(63)),
        format!("0b_{}", "1".repeat(63)),
        format!("0b{}_{}", "1".repeat(31), "1".repeat(32)),
        format!("0b{}_{}", "1".repeat(32), "1".repeat(32)),
        format!("0b0{}", "1".repeat(63)),
        format!("0b{}L", "1".repeat(62)),
        format!("0b_{}", "_".repeat(70)),
        format!("0b1{}", "_".repeat(70)),
    ];
    let edges: Vec<&str> = edge_binaries.iter().map(|s| s.as_str()).collect();
    assert_all("edge binaries", &edges);

    // Every run length around the lines the fast check draws (15 hex digits, 63 binary ones), in
    // four shapes (all one digit, the smallest value that is too big, the largest that fits, a
    // zero in front), with a `_` first, in the middle, last or none, with and without the `L`.
    let mut swept: Vec<String> = Vec::new();
    for (prefix, max_len, nine, top, below) in [
        ("0x", 20usize, 'F', "8", "7F"),
        ("0X", 20, 'f', "8", "7f"),
        ("0b", 66, '1', "1", "01"),
        ("0B", 66, '1', "1", "01"),
    ] {
        for len in 0..=max_len {
            let ones: String = std::iter::repeat(nine).take(len).collect();
            let too_big = if len == 0 { String::new() } else { format!("{top}{}", "0".repeat(len - 1)) };
            let fits = if len == 0 { String::new() } else { format!("{}{}", &below[..1], below[1..].repeat(len.saturating_sub(1)).chars().take(len - 1).collect::<String>()) };
            let zero_first = if len == 0 { String::new() } else { format!("0{}", ones.chars().take(len - 1).collect::<String>()) };
            for body in [ones, too_big, fits, zero_first] {
                let n = body.chars().count();
                let mut variants = vec![body.clone()];
                if n > 0 {
                    for at in [0, n / 2, n - 1] {
                        let mut with_gap: Vec<char> = body.chars().collect();
                        with_gap[at] = '_';
                        variants.push(with_gap.into_iter().collect());
                    }
                }
                variants.push(format!("{body}_"));
                for variant in variants {
                    for suffix in ["", "L", "l"] {
                        swept.push(format!("{prefix}{variant}{suffix}"));
                    }
                }
            }
        }
    }
    let swept: Vec<&str> = swept.iter().map(|s| s.as_str()).collect();
    assert_all("radix runs around the fast check", &swept);
    assert_all("hex and binary", &named);
    let longs: Vec<&str> = long_binaries.iter().map(|s| s.as_str()).collect();
    assert_all("long binary", &longs);
    for input in [&b"0x\xff"[..], b"0xF\xc3", b"0b1\xff", b"0xFFL\xc3\xa9", b"0b1L\xff", b"0xF_\xff"] {
        assert_same("hex and binary, invalid utf-8", input);
    }
}

#[test]
fn long_and_separated_numbers() {
    let big = [
        "1_000", "1_000_000", "1__0", "1_", "_1", "1_.5", "1._5", "1.5_0", "1.5_", "31_557_600.0", "1_0e5",
        "1_0e_5", "1_0f", "1.5_0f", "1_000L", "1_0_0L", "123L", "123l", "123Lx", "123L5", "123L_", "123LL",
        "-123L", "-1_0L", "10000000000", "2147483647", "2147483648", "-2147483648", "-2147483649", "1000000000",
        "0000000001", "9223372036854775807", "9223372036854775808", "-9223372036854775808",
        "99999999999999999999", "99999999999999999999L", "0L", "5L.5", "1.5L", "1e5L", "1_000-2-3", "1-2_0-3",
        "1_0_0_0_0_0_0_0_0_0_0", "12345678901f", "12345678901e5", "1_000.5e3", "1_000.5f", "1_2.3_4",
        "-1_2.3_4", "1 000", "1_000 2_000", "a=1_000\nb=2_000", "[1_000,2_000]", "1000000000L", "5Lx", "5L\n",
        "@DATA(\n  n = 1_000\n  m = 10000000000\n  k = 5L\n)", "-0_1", "0_1", "00_1", "0_0.0_0",
        // a dash after a fraction goes on into a date in the full scanner
        "1.1_1-", "1_0.5-3", "-1_0.5-3", "1.5-3", "1_0.5-3-4", "1.1_1-x", "1_0.5 -3",
        // a separator after the ten or more digits of a number the plain scanner does not take
        "12345678901_", "12345678901__1", "12345678901_x", "12345678901_1", "12345678901_.5", "1234567890_1_",
        // and after a fraction that has a separator
        "1_0.5_", "1_0.5__0", "1_0.5_x", "1_0.5_.5", "1_0.5_0_",
    ];
    assert_all("long and separated", &big);
    for input in [&b"1_000\xff"[..], b"123L\xc3", b"10000000000\xff", b"1_0.5\xc3\xa9"] {
        assert_same("long and separated, invalid utf-8", input);
    }
}

#[test]
fn prefixed_constructors() {
    assert_all(
        "constructors",
        &[
            "t:(1,2)", "b:(\"x\")", "r:(\"^a\")", "x:(", "t:", "t::", "t: (", "T:(", "tt:(", "a.t:(", "t:(t:(1))",
            "b:(\"\")r:(\"\")", "t:(b:(r:(", "a<tuple<int,int>> = t:(1, 2)", "t:(\n1)", "b:\n(", "t\n:(", "bt:(",
            "r:(\"[a-z]+\")", "x = r:(\"a\")\n y = t:(1)", "a:(", "b :(", "t:(\u{e9}", "\u{e9}t:(", "t:( t:(",
            "@DATA(\n  a = t:(1,2)\n  b = b:(\"x\")\n  c = r:(\"y\")\n)",
            "@QUICKFUNCS(\n  ~f() { return t:(1) }\n)", "@RAW(\n  content -> t:(1)\n)", "t:(1)\nt:(2)\n\nt:(3)",
            "1 t:(", "t:(1)t:(2)", "t:(", "(t:(", "b:b:(", "t:t:(", "r:(r:(",
        ],
    );
    assert_same("constructor, invalid utf-8", b"t:(\xff)");
    assert_same("constructor, invalid utf-8", b"b:(\"\xff\")r:(");
}

#[test]
fn section_headers() {
    let names = [
        "DATA", "data", "Data", "CONFIG", "config", "DLM", "dlm", "ENUMS", "enums", "IMPORTS", "imports",
        "QUICKFUNCS", "quickfuncs", "SECURITY", "security", "RAW", "raw", "SCHEMA", "schema",
    ];
    let mut inputs: Vec<String> = Vec::new();
    for name in names {
        inputs.push(format!("@{}(", name));
        inputs.push(format!("@{}", name));
        inputs.push(format!("x\n@{}(\n  a = 1\n)\n@{}(\n)", name, name));
    }
    let refs: Vec<&str> = inputs.iter().map(|s| s.as_str()).collect();
    assert_all("section headers", &refs);
    assert_all(
        "section headers, near misses",
        &[
            "@FOO", "@", "@@", "@DAT", "@DATAX", "@ DATA", "@DATA@CONFIG", "@DATA(@CONFIG(", "@DATA\n@CONFIG\n@RAW\n",
            "@DATA(\n a = 1\n)\n@ENUMS(\n E { A, B }\n)", "x @DATA y", "1@DATA", "\"@DATA\"", "`@DATA`",
            "// @DATA", "/* @DATA */", "@Data1", "@DATA_X", "@DATA-X", "@\u{e9}", "@DATA\u{e9}", "@dAtA", "@d",
            "@QUICKFUNCS(\n $\"a\"\n)\n@DATA(\n $\"b\"\n)\n@IMPORTS(\n $\"c\"\n)", "@RAW(\n  content -> @DATA\n)",
            "@CONFIG(\n)\n@CONFIG(\n)", "@DATA(\n)\n@CONFIG(\n)\n@DATA(\n)", "@@DATA", "@DATA@", "@ENUMS@ENUMS",
        ],
    );
    assert_same("section header, invalid utf-8", b"@DATA\xff");
    assert_same("section header, invalid utf-8", b"@\xffDATA(");
}

#[test]
fn every_short_radix_and_separated_number() {
    let pieces = ["1", "0", "f", "_", "L", "x", "g", "."];
    for prefix in ["0x", "0X", "0b", "0B"] {
        sweep_pieces(prefix, &pieces, 5);
    }
    let pieces = ["1", "_", "L", "l", ".", "e", "f", "x"];
    for prefix in ["1", "12345678901", "-1", "0", "9999999999"] {
        sweep_pieces(prefix, &pieces, 5);
    }
}

#[test]
fn every_short_constructor_and_section_header() {
    sweep_pieces(
        "",
        &["@DATA", "@data", "@", "t:(", "t:", "b:(", "r:(", "(", ")", "x", " ", "\n", "$\"a\""],
        4,
    );
    sweep_pieces(
        "@QUICKFUNCS(\n",
        &["@DATA", "@", "t:(", "t:", "(", "x", " ", "\n", "$\"a\"", "`a`", "@RAW"],
        4,
    );
    sweep_bytes(b"@", &[b'D', b'A', b'T', b'a', b'(', b'@', b' ', b'\n', b'_'], 5);
}

/// The new kinds, their spans, and the values `to_tokens` gives.
#[test]
fn the_remaining_forms_are_compact_and_their_spans_are_what_they_say() {
    let settings = OperationalSettings::default();
    let compact = Tokenizer::new_with_error_manager(
        "@DATA(\n 0xFF 0b1 0x1L 0b1L 1_000 10000000000 123L 1_0.5 0xFFFFFFFF t:(b:(r:(\n)",
        &settings,
        ErrorManager::new_isolated_silent(),
    )
    .tokenize_compact();
    let kinds: Vec<RawKind> = compact.tokens.iter().map(|t| t.kind).collect();
    assert_eq!(
        kinds,
        [
            RawKind::Section, RawKind::Symbol, RawKind::HexInteger, RawKind::BinaryInteger, RawKind::HexLong,
            RawKind::BinaryLong, RawKind::IntegerWide, RawKind::Long, RawKind::Long, RawKind::DoubleSeparated,
            RawKind::HexInteger, RawKind::TupleConstructor, RawKind::Symbol, RawKind::BlobConstructor,
            RawKind::Symbol, RawKind::RegexConstructor, RawKind::Symbol, RawKind::Symbol, RawKind::Eof,
        ]
    );
    // the digits after the prefix, the suffix is the byte after the span, a header is all of it
    let texts: Vec<&str> = compact.tokens.iter().map(|t| compact.text_of(t)).collect();
    assert_eq!(texts[0], "@DATA");
    assert_eq!(&texts[2..6], ["FF", "1", "1", "1"]);
    assert_eq!(&texts[6..10], ["1_000", "10000000000", "123", "1_0.5"]);
    assert_eq!(texts[11], "t:");
    // a header carries the section it opens
    assert_eq!(compact.tokens[0].section, dixscript::Compiler::Core::Tokenizer::token::SectionId::Data);
    let tokens = compact.to_tokens().tokens;
    assert_eq!(tokens[0].token_type, TokenType::SectionData);
    assert_eq!(tokens[2].token_type, TokenType::Integer(255));
    assert_eq!(tokens[3].token_type, TokenType::Integer(1));
    assert_eq!(tokens[4].token_type, TokenType::Long(1));
    assert_eq!(tokens[5].token_type, TokenType::Long(1));
    assert_eq!(tokens[6].token_type, TokenType::Integer(1000));
    assert_eq!(tokens[7].token_type, TokenType::Long(10_000_000_000));
    assert_eq!(tokens[8].token_type, TokenType::Long(123));
    assert_eq!(tokens[9].token_type, TokenType::Double(10.5));
    assert_eq!(tokens[10].token_type, TokenType::Long(0xFFFF_FFFF));
    assert_eq!(tokens[11].token_type, TokenType::TupleConstructor(String::new()));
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
        "i", "t", "r", "u", "`", "$", ":", "(", ")", "\\",
    ];
    // Length 3 over 32 pieces is about 33,000 strings; the prefixes change what the lexer accepts.
    sweep("", &alphabet, 3);
    sweep("@RAW(content -> ", &alphabet, 2);
    sweep("@QUICKFUNCS(", &alphabet, 2);
    sweep("@DATA(\n  v = ", &alphabet, 2);
}
