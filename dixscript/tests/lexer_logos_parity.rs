// ============================================================================
// NOTICE: Full documentation, design decisions, and fix history for this file
// live in docs/dixscript/compiler.md, section "tests/lexer_logos_parity.rs"
// ============================================================================
//! The lexers and strategies that `benches/lexer_vs_logos.rs` compares do the same work.
//!
//! A throughput comparison only means something if everything timed does the same work, so this
//! fails when that stops being true:
//!
//! - the `logos` lexer in `benches/support/logos_lexer.rs` finds the same tokens as DixScript's
//!   lexer on every input. Tokens are compared by family and in order: a number of any form is a
//!   number, an operator or a symbol is punctuation, and so on;
//! - `tokenize_compact().to_tokens()` returns exactly what `tokenize()` does (every token with its
//!   line, column and section, the metadata and the lists), and the compact stream has as many
//!   tokens as the rich one;
//! - the six line and column strategies of `benches/support/line_col_model.rs` find the same
//!   tokens, and the position the newline table gives for a token, by cursor and by binary
//!   search, equals the one tracked in the scan loop and a plain count of the bytes.
//! - `stored_tokens`, the `logos` function the benchmark times as `logos_stored`, returns the tokens
//!   `count_tokens` counts, in order, with spans that are inside the input and do not overlap.
//! - the drop-in fixtures of `benches/fixtures/lexer/` (which have no `logos` column) are read as
//!   documented, and the compact scanner agrees with `tokenize` on every one of them and on a
//!   sample of the forms they are likely to have.

use dixscript::Compiler::Core::Config::OperationalSettings;
use dixscript::Compiler::Core::Tokenizer::{RawKind, TokenType, Tokenizer};

#[path = "../benches/support/lexer_inputs.rs"]
mod lexer_inputs;
#[path = "../benches/support/line_col_model.rs"]
mod line_col_model;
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
fn the_stored_logos_tokens_are_the_ones_counted_in_order_and_inside_the_input() {
    for (name, input) in lexer_inputs::all_inputs() {
        let stored = logos_lexer::stored_tokens(&input);
        assert_eq!(stored.len(), logos_lexer::count_tokens(&input), "{name}: token count");
        let kinds: Vec<_> = stored.iter().map(|(kind, _, _)| *kind).collect();
        assert_eq!(kinds, logos_lexer::kinds(&input), "{name}: kinds");
        let mut last_end = 0u32;
        for (_, start, end) in &stored {
            assert!(last_end <= *start && start < end && (*end as usize) <= input.len(), "{name}: span {start}..{end}");
            last_end = *end;
        }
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

// ── The compact scanner ──────────────────────────────────────────────────────

fn assert_compact_equals_rich(name: &str, input: &str) {
    let settings = OperationalSettings::default();
    let rich = Tokenizer::new(input, &settings).tokenize();
    let compact = Tokenizer::new(input, &settings).tokenize_compact();
    let compact_len = compact.tokens.len();
    let last_kind = compact.tokens.last().map(|t| t.kind);
    assert_eq!(
        compact_len,
        rich.tokens.len(),
        "{}: the compact stream and the rich one have different lengths",
        name
    );
    let converted = compact.to_tokens();
    if let Some(at) = (0..rich.tokens.len().min(converted.tokens.len())).find(|&i| rich.tokens[i] != converted.tokens[i] || rich.tokens[i].section != converted.tokens[i].section) {
        panic!(
            "{}: first difference at token {} (`Token::eq` ignores the section, this compares it too)\n  tokenize:          {:?} {:?}\n  compact.to_tokens: {:?} {:?}",
            name, at, rich.tokens[at], rich.tokens[at].section, converted.tokens[at], converted.tokens[at].section
        );
    }
    assert_eq!(rich.tokens.len(), converted.tokens.len(), "{}: to_tokens changed the number of tokens", name);
    assert_eq!(
        format!("{:?}", (&rich.metadata, &rich.prefixed_constructors, &rich.static_calls)),
        format!("{:?}", (&converted.metadata, &converted.prefixed_constructors, &converted.static_calls)),
        "{}: metadata or call lists differ",
        name
    );
    assert_eq!(last_kind, Some(RawKind::Eof), "{}: the stream does not end with Eof", name);
}

#[test]
fn the_compact_scanner_returns_what_tokenize_returns_on_every_benchmark_input() {
    for (name, input) in lexer_inputs::all_inputs() {
        assert_compact_equals_rich(name, &input);
    }
}

#[test]
fn the_compact_scanner_agrees_with_tokenize_on_small_hand_written_cases() {
    for (name, input) in [
        ("numbers", "a = 1  b = -2  c = 3.5  d = 1e5  e = 2.5f  f = 0xFF  g = 0b101  h = 1_000L  i = 007  j = 0.25  k = 0"),
        ("dates", "when = 2025-01-15  at = 2025-01-15T10:30:00Z"),
        ("strings", "s = \"a\\nb\"  t = 'c'  u = `raw`  v = \"\"  w = \"two\nlines\""),
        ("words", "if else true false null truee if-x a-b_c _x x1 from_cloud timestamp"),
        ("operators", "a => b :: c -> d ** e == f != g <= h >= i && j || k << l >> m += n"),
        ("comments", "x // line\n/* block\nspan */ y // last"),
        ("braces", "{ a { b } } @RAW(\n content -> { x { y } z }\n) { }"),
    ] {
        assert_compact_equals_rich(name, input);
    }
}

// ── The line and column strategies ───────────────────────────────────────────

fn model_inputs() -> Vec<(String, String)> {
    let mut inputs: Vec<(String, String)> = lexer_inputs::all_inputs().into_iter().map(|(n, t)| (n.to_string(), t)).collect();
    for (name, text) in [
        ("empty", ""),
        ("only_whitespace", "  \n\n \t \r\n  "),
        ("no_trailing_newline", "a = 1\nb = 2"),
        ("comment_at_end", "a // c"),
        ("comment_then_lines", "// one\n// two\nx\n\n\ny"),
        ("string_with_newlines", "s = \"a\nb\n\nc\"  t = 'x\ny'  z"),
        ("crlf", "a = 1\r\nb = 2\r\n\r\nc"),
        ("numbers_and_words", "a=-12 b=3.5e-2 c=1_000 if x then y"),
    ] {
        inputs.push((name.to_string(), text.to_string()));
    }
    inputs
}

#[test]
fn the_six_line_and_column_strategies_find_the_same_tokens() {
    for (name, input) in model_inputs() {
        let bytes = input.as_bytes();
        let inline = line_col_model::tokens_inline(bytes);
        let (with_table, _) = line_col_model::tokens_with_table(bytes);
        let plain = line_col_model::tokens_plain(bytes);
        assert_eq!(inline.len(), with_table.len(), "{}", name);
        assert_eq!(inline.len(), plain.len(), "{}", name);
        for i in 0..inline.len() {
            let a = (inline[i].kind, inline[i].start, inline[i].end);
            assert_eq!(a, (with_table[i].kind, with_table[i].start, with_table[i].end), "{} token {}", name, i);
            assert_eq!(a, (plain[i].kind, plain[i].start, plain[i].end), "{} token {}", name, i);
        }
        // What the functions the benchmark times return is built from the same pieces.
        assert_eq!(line_col_model::inline_20(bytes), inline.len(), "{}", name);
        assert_eq!(line_col_model::none_20(bytes), inline.len(), "{}", name);
        assert_eq!(line_col_model::none_12(bytes), inline.len(), "{}", name);
        let table_len = line_col_model::line_starts_by_memchr(bytes).len();
        assert_eq!(line_col_model::table_in_scan(bytes), inline.len() + table_len, "{}", name);
        assert_eq!(line_col_model::table_pass(bytes), inline.len() + table_len, "{}", name);
        assert_eq!(line_col_model::table_all_positions(bytes), inline.len(), "{}", name);
    }
}

#[test]
fn the_newline_table_gives_the_position_the_scan_loop_tracks() {
    for (name, input) in model_inputs() {
        let bytes = input.as_bytes();
        let inline = line_col_model::tokens_inline(bytes);
        let (tokens, table) = line_col_model::tokens_with_table(bytes);

        // The table the scan builds is the one a separate pass over the bytes builds.
        assert_eq!(table, line_col_model::line_starts_by_memchr(bytes), "{}: table", name);

        // A position for every token by cursor, against what the loop tracked.
        let by_cursor = line_col_model::positions_for_all(&tokens, &table);
        assert_eq!(by_cursor.len(), inline.len(), "{}", name);
        let step = (inline.len() / 200).max(1);
        for (i, token) in inline.iter().enumerate() {
            assert_eq!(by_cursor[i], (token.line, token.col), "{} token {}: cursor", name, i);
            assert_eq!(
                line_col_model::position_of(&table, token.start),
                (token.line, token.col),
                "{} token {}: binary search",
                name,
                i
            );
            // Counting the bytes is slow, so look at a sample.
            if i % step == 0 {
                assert_eq!(
                    line_col_model::position_by_counting(bytes, token.start as usize),
                    (token.line, token.col),
                    "{} token {}: counting",
                    name,
                    i
                );
            }
        }
    }
}

// ── The drop-in fixtures ───────────────────────────────────────────

/// The forms a file full of masks, colors and blobs has, and that the committed fixtures may not:
/// hex and binary numbers with and without `L` and `_`, a number too big for an `i32`, a color, the
/// three prefixed constructors and a section header.
const FIXTURE_SAMPLE: &str = "@DATA(\n  mask = 0xFF00\n  addr = 0x7FFFFFFF\n  big = 0xFFFFFFFFFFL\n  \
    sep = 0xFF_00\n  bits = 0b1010_1100\n  wide = 0b1111111111111111111111111111111111L\n  \
    color = #FF8800\n  n = 1_000_000\n  l = 123456789012L\n  d = 1_000.5\n  \
    when = t:(2025-01-15)\n  data = b:(\"SGVsbG8=\")\n  re = r:(\"\\\\d{3}\")\n)\n";

#[test]
fn the_fixture_loader_reads_the_files_the_bench_runs() {
    let dir = tempfile::tempdir().unwrap();
    let write = |name: &str, bytes: &[u8]| std::fs::write(dir.path().join(name), bytes).unwrap();
    write("b.mdix", b"b = 1\n");
    write("a one.mdix", b"a = 1\n");
    write("a_one.mdix", b"a = 2\n");
    write("UPPER.MDIX", b"u = 1\n");
    write("x-y.mdix", b"x = 1\n");
    write("notes.txt", b"not a fixture\n");
    write("empty.mdix", b"");
    write("latin1.mdix", &[0x61, 0x20, 0x3D, 0x20, 0xE9, 0x0A]); // 0xE9 alone is not UTF-8
    std::fs::create_dir(dir.path().join("folder.mdix")).unwrap();

    let loaded = lexer_inputs::fixture_inputs_in(dir.path());
    let names: Vec<&str> = loaded.iter().map(|(name, _)| name.as_str()).collect();
    // Sorted by path ("U" is below "a", a space is below "_"); `a one` and `a_one` both clean to
    // `a_one`, so the second one gets a `_` added; a dash is kept; the other four names are
    // skipped or ignored.
    assert_eq!(names, ["fixture_UPPER", "fixture_a_one", "fixture_a_one_", "fixture_b", "fixture_x-y"]);
    assert_eq!(loaded[1].1, "a = 1\n");
    assert_eq!(loaded[2].1, "a = 2\n");
    assert!(lexer_inputs::fixture_inputs_in(&dir.path().join("missing")).is_empty());
}

#[test]
fn the_compact_scanner_agrees_with_tokenize_on_every_fixture_and_on_a_sample_of_their_forms() {
    for (name, input) in lexer_inputs::fixture_inputs() {
        assert_compact_equals_rich(&name, &input);
    }
    assert_compact_equals_rich("fixture_sample", FIXTURE_SAMPLE);

    // The sample has to reach the forms it is there for, or the check above says nothing about them.
    let settings = OperationalSettings::default();
    let compact = Tokenizer::new(FIXTURE_SAMPLE, &settings).tokenize_compact();
    for kind in [
        RawKind::HexInteger,
        RawKind::HexLong,
        RawKind::BinaryInteger,
        RawKind::BinaryLong,
        RawKind::HexColor,
        RawKind::Long,
        RawKind::DoubleSeparated,
        RawKind::BlobConstructor,
        RawKind::TupleConstructor,
        RawKind::RegexConstructor,
        RawKind::Section,
    ] {
        assert!(compact.tokens.iter().any(|t| t.kind == kind), "the sample has no {:?} token", kind);
    }
}
