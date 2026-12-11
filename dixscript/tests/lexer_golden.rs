// ============================================================================
// NOTICE: Full documentation, design decisions, and fix history for this file
// live in docs/dixscript/compiler.md, section "tests/lexer_golden.rs"
// ============================================================================
//! The lexer's output, pinned.
//!
//! Every input here is tokenized and its whole result (every token with its line, column and
//! section, the metadata, the constructor and call lists, and the lexical errors that were
//! reported) is folded into one hash. The expected hashes in `EXPECTED` were recorded from the
//! lexer as it was before the speed pass (the `phf` keyword map, byte-at-a-time position
//! tracking, a UTF-8 validation of every text span), so a change to the lexer that moves any
//! token, position or error on any of these inputs fails here.
//!
//! Inputs: hand-written edge cases for every token family, every one-byte input, every pair of a
//! byte and `x`, every two- and three-byte string over a 40-byte alphabet (also after a
//! `@QUICKFUNCS(` and a `@RAW(content -> ` prefix, which change what the lexer accepts), 20,000
//! random strings, and three real files.
//!
//! Each input is run through both entry points. `Tokenizer::new` (text) and
//! `new_from_bytes` must agree on every valid UTF-8 input; the text entry point cuts spans
//! with a char-boundary check, the bytes one validates them.
//!
//! Each run is also made with `tokenize_compact().to_tokens()`, and must give the same tokens,
//! metadata and errors as `tokenize()` under the same strategy and entry point: the compact
//! scanner is checked against the full one on every input here, not only against the hashes.
//!
//! To record the hashes again after a change to the lexer's output that is meant (a new token
//! type, say), run this file with `LEXER_GOLDEN_RECORD=1 cargo test --test lexer_golden --
//! --nocapture` and paste the printed lines into `EXPECTED`.

use dixscript::Compiler::Core::Config::operational_settings::ErrorHandlingStrategy;
use dixscript::Compiler::Core::Config::OperationalSettings;
use dixscript::Compiler::Core::Tokenizer::Tokenizer;
use dixscript::ErrorManager::ErrorManager;
use std::path::Path;

fn fnv(hash: &mut u64, text: &str) {
    for byte in text.bytes() {
        *hash ^= byte as u64;
        *hash = hash.wrapping_mul(0x100000001b3);
    }
}

const SEED: u64 = 0xcbf29ce484222325;

/// (tokens, metadata and lists, errors) of one run.
fn run(input: &[u8], text: Option<&str>, strategy: ErrorHandlingStrategy, compact: bool) -> (u64, u64, u64) {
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
    let mut tokens = SEED;
    for t in &result.tokens {
        fnv(&mut tokens, &format!("{:?}|{}|{}|{:?};", t.token_type, t.line, t.column, t.section));
    }
    let mut meta = SEED;
    fnv(&mut meta, &format!("{:?}{:?}{:?}", result.metadata, result.prefixed_constructors, result.static_calls));
    let mut errors = SEED;
    for e in manager.get_lexical_errors() {
        fnv(
            &mut errors,
            &format!(
                "{:?}|{}|{}|{}|{:?}|{:?}|{:?}|{:?};",
                e.error_type, e.message, e.line, e.column, e.suggestion, e.source_line, e.error_indicator, e.severity
            ),
        );
    }
    fnv(&mut errors, &format!("{}{}", manager.has_errors(), manager.should_terminate_parsing()));
    (tokens, meta, errors)
}

/// One input under one strategy, through both entry points, which must agree, and through the
/// compact scanner, which must agree with the full one.
fn digest(input: &[u8], strategy: ErrorHandlingStrategy) -> (u64, u64, u64) {
    let from_bytes = run(input, None, strategy, false);
    let compact_from_bytes = run(input, None, strategy, true);
    assert_eq!(
        from_bytes,
        compact_from_bytes,
        "the compact scanner disagrees with tokenize on {:?} (bytes entry point)",
        String::from_utf8_lossy(input)
    );
    if let Ok(text) = std::str::from_utf8(input) {
        let from_text = run(input, Some(text), strategy, false);
        assert_eq!(from_bytes, from_text, "text and bytes entry points disagree on {:?}", input);
        let compact_from_text = run(input, Some(text), strategy, true);
        assert_eq!(
            from_text, compact_from_text,
            "the compact scanner disagrees with tokenize on {:?} (text entry point)",
            text
        );
    }
    from_bytes
}

fn fold(acc: &mut u64, d: (u64, u64, u64)) {
    fnv(acc, &format!("{:016x}{:016x}{:016x}", d.0, d.1, d.2));
}

fn edge_hash(input: &[u8]) -> u64 {
    let mut acc = SEED;
    fold(&mut acc, digest(input, ErrorHandlingStrategy::Continue));
    fold(&mut acc, digest(input, ErrorHandlingStrategy::Halt));
    acc
}

fn group_hash<I: IntoIterator<Item = Vec<u8>>>(inputs: I) -> u64 {
    let mut acc = SEED;
    for input in inputs {
        fold(&mut acc, digest(&input, ErrorHandlingStrategy::Continue));
    }
    acc
}

const ALPHABET: &[u8] = b"abtr019xeELTZ-+._:(){}\"'`\\\n \t#@$/*=<>,\x80\xff";

fn all_strings(prefix: &[u8], len: usize) -> Vec<Vec<u8>> {
    let mut out = Vec::new();
    let mut idx = vec![0usize; len];
    loop {
        let mut input = prefix.to_vec();
        input.extend(idx.iter().map(|&i| ALPHABET[i]));
        out.push(input);
        let mut k = 0;
        while k < len {
            idx[k] += 1;
            if idx[k] < ALPHABET.len() { break; }
            idx[k] = 0;
            k += 1;
        }
        if k == len { return out; }
    }
}

fn random_strings(count: usize) -> Vec<Vec<u8>> {
    let mut x: u64 = 0x9E3779B97F4A7C15;
    let mut next = move || { x ^= x << 13; x ^= x >> 7; x ^= x << 17; x };
    (0..count)
        .map(|_| {
            let len = 5 + (next() % 28) as usize;
            (0..len).map(|_| ALPHABET[(next() % ALPHABET.len() as u64) as usize]).collect()
        })
        .collect()
}

fn corpus(relative: &str) -> Vec<u8> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("mdix_files").join(relative);
    std::fs::read(&path).unwrap_or_else(|e| panic!("{}: {}", path.display(), e))
}

const EDGE_CASES: &[(&str, &[u8])] = &[
    ("empty", b""),
    ("whitespace_only", b"   \n\t\r\n  "),
    ("nul_byte", b"a\x00b"),
    ("bom", b"\xef\xbb\xbf@DATA(a = 1)"),
    ("crlf", b"@DATA(\r\n a = 1,\r\n b = \"x\"\r\n)\r\n"),
    ("integers", b"1 12 123 1_000 1_000_000 -5 -0 0 00 007"),
    ("floats", b"1.5 -1.5 0.0 1e5 1E-5 1e+5 1.5e3 1e 1e+ 1.e5 1."),
    ("long_and_suffixes", b"9999999999 99999999999999999999 -2147483648 2147483648 3L 3l 9_000_000_000L 12Level 12L 1.5f 2f 3F 1e5f"),
    ("hex_and_binary", b"0x 0xFF 0xFF_FF 0xDEAD_BEEFL 0xG 0b 0b1010 0b2 0B11 0b1_0L 0X1f"),
    ("dates_and_timestamps", b"2024-01-01 2024-01-01T10:00:00Z 2024-01-01T10:00:00+05:30 2024-01-01T10:00:00.123Z 2024-01-01T10:00:00-08:00 2024-1-1 1-2-3-4 5- -"),
    ("number_oddities", b"--5 -5- 1__0 1_ _1 0_0 1.5.5 1..5"),
    ("decimals_fast_path", b"0.1 0.2 0.30000000000000004 4.35 9007199254740992.0 9007199254740993.0 0.0000000000000000000001 0.00000000000000000000001 123456789012345678.9 -0.0 007.5"),
    ("identifiers", b"a b_c d-e f-g- h--i j-1 k_-l _x __ x1 x-y-z"),
    ("identifiers_quickfuncs", b"@QUICKFUNCS(\n f(a, b) { return a-b; }\n g(x-y)\n)\n"),
    ("keywords", b"true false truee falsey null if else elif then and or not int hex chk let mut any enum date bool blob miss from float tuple regex array const long string double object return global verify timestamp from_cloud from_clouds timestam"),
    ("constructors", b"b:(x) t:(1,2) r:(a+) b::c b: 5 t::x x:(y) r:( b:"),
    ("non_ascii_identifiers", b"caf\xc3\xa9 na\xc3\xafve \xe2\x82\xac \xf0\x9f\x98\x80 \xff\xfe ab\x80cd"),
    ("strings", b"\"a\" \"b\\n\" \"c\\\"d\" 'e' 'f\\'g' \"\" ''"),
    ("string_unterminated", b"\"unterminated"),
    ("string_with_newline", b"\"line\nbreak\""),
    ("string_escape_at_end", b"\"esc at end\\"),
    ("single_unterminated", b"'single unterminated"),
    ("strings_utf8", b"\"caf\xc3\xa9\" \"\xff\xfe\" \"x\xc3\" \"\xe2\x82\xac\""),
    ("raw_strings", b"`raw string` `with \"quotes\" and \\ backslash` `multi\nline`"),
    ("raw_string_unterminated", b"`unterminated raw"),
    ("raw_string_utf8", b"`caf\xc3\xa9` `\xff`"),
    ("line_comments", b"// line comment\na // trailing\n// last no newline"),
    ("block_comments", b"/* block */ x /* multi\nline\n   block */ y /* unterminated"),
    ("comment_edges", b"/**/ /***/ /* a */*/ //\n//"),
    ("comments_utf8", b"// caf\xc3\xa9\n/* \xff */ // \xe2\x82"),
    ("operators", b"=> :: -> ** %% %& &% ++ -- += -= *= /= %= == != <= >= && || << >> ~? &= |= ^= **= <<= >>= >_< + - * / % ^ & | < > = ! ~ ?"),
    ("operator_runs", b"a->b a-->b a=>b a==b a===b <<<= >>>= >_ >_< >_<<"),
    ("symbols", b"( ) { } [ ] , ; : . @ # $ ` \\ \x07 \x1b \x7f \xa0 \xc3\xa9"),
    ("sections", b"@CONFIG(version -> \"1.0.0\") @DATA(a = 1) @ENUMS(E{A=1}) @IMPORTS(x) @QUICKFUNCS(f(){return 1;}) @DLM(x) @SECURITY(s) @RAW(r) @SCHEMA(s) @UNKNOWN @ @1 @data @Data @DaTa"),
    ("interpolated", b"@QUICKFUNCS(\n a = $\"x {y} z\" b = $'q' c = $\"un {terminated\n)"),
    ("interpolated_outside_quickfuncs", b"@DATA(a = $\"not advanced {x}\")"),
    ("hex_colors", b"#FF00AA #fff #12345678 #123456789 #1234567890 # #xyz #ABCDEFG"),
    ("raw_block", b"@RAW(\n  a {\n    meta_data -> { id = \"x\" }\n    content -> {\n---tag\npayload bytes \xff\x00\x01 ---notit\n---tag\n}\n  }\n)\n"),
    ("raw_block_malformed", b"@RAW(content -> { no delimiter }) @RAW(content -> {\n---t\nunterminated payload"),
    ("raw_block_empty_tag", b"@RAW(content -> {\n---\nempty tag\n---\n})"),
    ("data_section", b"@DATA(\n  name = \"Test\",\n  count = 42,\n  ratio = 3.14,\n  flag = true,\n  nothing = null,\n  list = [1, 2, 3],\n  when = 2024-06-01,\n  color = #FF00AA\n)\n"),
    ("whitespace_runs", b"a               b                c                 d\n                                        e\n\n\n\n\n\n\n\n\n\n\n\n\n\n\n\n\n\n\n\nf \t \t\r\n\r\n   g                                                                                                    \n                                                                                                    h"),
    ("trailing_whitespace", b"x \n\n  "),
];

fn computed() -> Vec<(String, u64)> {
    let mut out: Vec<(String, u64)> = Vec::new();
    for (name, input) in EDGE_CASES {
        out.push((format!("edge/{}", name), edge_hash(input)));
    }
    out.push(("group/single_bytes".into(), group_hash((0..=255u8).map(|b| vec![b]))));
    out.push((
        "group/byte_and_x".into(),
        group_hash((0..=255u8).flat_map(|b| [vec![b, b'x'], vec![b'x', b]])),
    ));
    out.push(("group/alphabet_2".into(), group_hash(all_strings(b"", 2))));
    out.push(("group/alphabet_2_after_quickfuncs".into(), group_hash(all_strings(b"@QUICKFUNCS(", 2))));
    out.push(("group/alphabet_2_after_raw_content".into(), group_hash(all_strings(b"@RAW(content -> ", 2))));
    out.push(("group/alphabet_3".into(), group_hash(all_strings(b"", 3))));
    out.push(("group/random_20000".into(), group_hash(random_strings(20_000))));
    for file in ["chemistry_db/elements_database.mdix", "intermediate/Configuration.mdix", "intermediate/ComplexFull.mdix"] {
        out.push((format!("corpus/{}", file), edge_hash(&corpus(file))));
    }
    out
}

/// Recorded from the lexer before the speed pass.
const EXPECTED: &[(&str, u64)] = &[
    ("edge/empty", 0x274e803663e19911),
    ("edge/whitespace_only", 0xce402add8b92af81),
    ("edge/nul_byte", 0xacf2fff069c99332),
    ("edge/bom", 0x41d8b558102e10c1),
    ("edge/crlf", 0x72478e660a6a509d),
    ("edge/integers", 0xa156a279bf579ea1),
    ("edge/floats", 0x42c8045e50309d61),
    ("edge/long_and_suffixes", 0xe94b752c10e9a75f),
    ("edge/hex_and_binary", 0xa6f4f700a2882acf),
    ("edge/dates_and_timestamps", 0xd3a42ec8ed96bbcd),
    ("edge/number_oddities", 0xb54eaac97c066ba5),
    ("edge/decimals_fast_path", 0x449e8cb23d191e39),
    ("edge/identifiers", 0x81f80d70d8bdff89),
    ("edge/identifiers_quickfuncs", 0xadff03ff4bb1b319),
    ("edge/keywords", 0xea259dd555495b1d),
    ("edge/constructors", 0x3d6ef20e97bf4459),
    ("edge/non_ascii_identifiers", 0xdc3a2ce958eab678),
    ("edge/strings", 0x1dac620b57ed4e51),
    ("edge/string_unterminated", 0xcd9a634fd3e3cad8),
    ("edge/string_with_newline", 0x94ea35a23362a461),
    ("edge/string_escape_at_end", 0xab476f776478936b),
    ("edge/single_unterminated", 0xfe467438c5434de4),
    ("edge/strings_utf8", 0x14f58343f4fe23f5),
    ("edge/raw_strings", 0x6a881ab122ed60c1),
    ("edge/raw_string_unterminated", 0x7caa0b777b88fcc4),
    ("edge/raw_string_utf8", 0x6f3ec51ccc6960ad),
    ("edge/line_comments", 0x97d198e23392af05),
    ("edge/block_comments", 0x413672491c98df74),
    ("edge/comment_edges", 0xb9bd9c002c364645),
    ("edge/comments_utf8", 0x0b9abd9698393325),
    ("edge/operators", 0x2d58b83d15a3e8c9),
    ("edge/operator_runs", 0x09ece3a43d15cd75),
    ("edge/symbols", 0x02ee61acc00c958d),
    ("edge/sections", 0x48a7145b851fef35),
    ("edge/interpolated", 0x8d81295367173cf0),
    ("edge/interpolated_outside_quickfuncs", 0xd413d61220989b8d),
    ("edge/hex_colors", 0x8a73c7b2337983e5),
    ("edge/raw_block", 0xdeb6c9c2a9f549f5),
    ("edge/raw_block_malformed", 0xaf5abfcafce00077),
    ("edge/raw_block_empty_tag", 0x76e57229355aa0fe),
    ("edge/data_section", 0xbfbc47dea549ffc5),
    ("edge/whitespace_runs", 0x8cfb18f92a50d945),
    ("edge/trailing_whitespace", 0xa6be8724278ac501),
    ("group/single_bytes", 0xc9ef7aae7d31fe23),
    ("group/byte_and_x", 0xdab1aa95e1524a29),
    ("group/alphabet_2", 0xd64eac8cb2fa420b),
    ("group/alphabet_2_after_quickfuncs", 0xdc5605ea4ff1bd26),
    ("group/alphabet_2_after_raw_content", 0x57b1f881620e5fe5),
    ("group/alphabet_3", 0xb7044c158b859fbf),
    ("group/random_20000", 0x1fb5b4c01eea411a),
    ("corpus/chemistry_db/elements_database.mdix", 0xccd4399de4f4d8d5),
    ("corpus/intermediate/Configuration.mdix", 0x88c42b8a556b46c5),
    ("corpus/intermediate/ComplexFull.mdix", 0xc8eb5a1b8b43ff95),
];

#[test]
fn the_token_stream_is_unchanged() {
    let computed = computed();
    if std::env::var("LEXER_GOLDEN_RECORD").is_ok() {
        for (name, hash) in &computed {
            println!("    (\"{}\", 0x{:016x}),", name, hash);
        }
        return;
    }
    assert_eq!(computed.len(), EXPECTED.len(), "the set of inputs changed; record the hashes again");
    let mut mismatches = Vec::new();
    for ((name, hash), (want_name, want)) in computed.iter().zip(EXPECTED) {
        assert_eq!(name, want_name, "the order of inputs changed");
        if hash != want { mismatches.push(name.clone()); }
    }
    assert!(mismatches.is_empty(), "the lexer output changed for: {:?}", mismatches);
}
