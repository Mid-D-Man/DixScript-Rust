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
