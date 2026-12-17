// ============================================================================
// NOTICE: Full documentation, design decisions, and fix history for this file
// live in docs/dixscript/compiler.md, section "benches/support/lexer_inputs.rs"
// ============================================================================
//! The inputs the lexer benchmarks run on.
//!
//! The generators below, apart from `generate_hex_heavy_input`, are copied unchanged from
//! `benches/lexer_throughput.rs`, so a number from `lexer_vs_logos` and a number from
//! `lexer_throughput` are measured on the same bytes. The real file is
//! `mdix_files/chemistry_db/elements_database.mdix`, when the checkout has it.
//!
//! [`all_inputs`] are the inputs every lexer is run on and compared on. [`fixture_inputs`] are the
//! files somebody dropped into `benches/fixtures/lexer/`: the benchmark runs DixScript's lexer on
//! them and nothing else, because `logos` has no rule for some forms a real file uses (the
//! prefixed constructors).
//!
//! Included with `#[path]` by `benches/lexer_vs_logos.rs` and by `tests/lexer_logos_parity.rs`.

#![allow(dead_code)]

use std::path::{Path, PathBuf};

// ── Input generators ──────────────────────────────────────────────────────────

fn generate_synthetic_input(statements: usize) -> String {
    let mut input = String::with_capacity(statements * 50);
    input.push_str("@CONFIG(\n  version -> \"1.0.0\"\n  features -> \"advanced\"\n)\n\n");
    input.push_str("@ENUMS(\n  AIType { PASSIVE = 0, NEUTRAL = 1, AGGRESSIVE = 2, BOSS = 3 }\n  LogLevel { DEBUG = 0, INFO = 1, WARN = 2, ERROR = 3 }\n)\n\n");
    input.push_str("@QUICKFUNCS(\n  ~enemy<object>(name, health<int>, damage<int>) {\n    return { name = name, health = health, damage = damage, armor = health / 10 }\n  }\n)\n\n");
    input.push_str("@DATA(\n");
    for i in 0..statements {
        match i % 12 {
            0  => input.push_str(&format!("  var_{i} = {i}\n")),
            1  => input.push_str(&format!("  str_{i} = \"value_{i}\"\n")),
            2  => input.push_str(&format!("  flt_{i} = {i}.5f\n")),
            3  => input.push_str(&format!("  dbl_{i} = {i}.14159\n")),
            4  => input.push_str(&format!("  bool_{i} = {}\n", i % 2 == 0)),
            5  => input.push_str(&format!("  arr_{i}:: {i}, {}, {}\n", i+1, i+2)),
            6  => input.push_str(&format!("  date_{i} = 2025-01-{:02}\n", (i % 28) + 1)),
            7  => input.push_str(&format!("  hex_{i} = #FF{:04X}\n", i % 0xFFFF)),
            8  => input.push_str(&format!("  ts_{i} = 2025-01-15T{:02}:30:00Z\n", i % 24)),
            9  => input.push_str(&format!("  obj_{i} = {{ id = {i}, name = \"item_{i}\" }}\n")),
            10 => input.push_str(&format!("  // comment line {i}\n  val_{i} = {i}\n")),
            _  => input.push_str(&format!("  calc_{i} = {i} + {} * {}\n", i+1, i+2)),
        }
    }
    input.push_str(")\n");
    input
}

fn generate_string_heavy_input(count: usize) -> String {
    let mut input = String::with_capacity(count * 90);
    input.push_str("@DATA(\n");
    for i in 0..count {
        input.push_str(&format!(
            "  s{i} = \"String with escape sequences\\n\\t and special chars: {i}\"\n"
        ));
    }
    input.push_str(")\n");
    input
}

fn generate_comment_heavy_input(count: usize) -> String {
    let mut input = String::with_capacity(count * 70);
    input.push_str("@DATA(\n");
    for i in 0..count {
        input.push_str(&format!("  // single-line comment {i}\n"));
        input.push_str(&format!("  var_{i} = {i}\n"));
        if i % 10 == 0 {
            input.push_str(&format!(
                "  /* multi-line comment {i}\n     spanning two lines */\n"
            ));
        }
    }
    input.push_str(")\n");
    input
}

fn generate_quickfuncs_heavy_input(count: usize) -> String {
    let mut input = String::with_capacity(count * 60);
    input.push_str("@QUICKFUNCS(\n");
    for i in 0..count {
        input.push_str(&format!(
            "  ~func{i}<object>(a<int>, b<int>, c<bool>) {{\n    if: c {{\n      return {{ x = a + b, y = a * b }}\n    }} else {{\n      return {{ x = a - b, y = a / b }}\n    }}\n  }}\n"
        ));
    }
    input.push_str(")\n@DATA(\n  x = 1\n)\n");
    input
}

fn generate_whitespace_heavy_input(count: usize) -> String {
    // Tests the SIMD whitespace-skip path — lots of blank lines between entries.
    let mut input = String::with_capacity(count * 30);
    input.push_str("@DATA(\n");
    for i in 0..count {
        input.push_str(&format!("\n\n  var_{i} = {i}\n\n"));
    }
    input.push_str(")\n");
    input
}

fn generate_hex_heavy_input(count: usize) -> String {
    // Hex and binary numbers with and without the `L` suffix, and hex colors: the forms a file
    // full of bit masks, addresses and colors is made of, and that the repo's own files have ten
    // of. A number that fits an `i32` and one that does not are both here.
    let mut input = String::with_capacity(count * 28);
    input.push_str("@DATA(\n");
    for i in 0..count {
        let v = (i as u64).wrapping_mul(2_654_435_761) & 0xFFFF_FFFF;
        match i % 6 {
            0 => input.push_str(&format!("  mask_{i} = 0x{:X}\n", v & 0x7FFF_FFFF)),
            1 => input.push_str(&format!("  addr_{i} = 0x{:08x}\n", v & 0x7FFF_FFFF)),
            2 => input.push_str(&format!("  big_{i} = 0x{:X}L\n", v | 0x1_0000_0000)),
            3 => input.push_str(&format!("  bits_{i} = 0b{:b}\n", v & 0xFFFF)),
            4 => input.push_str(&format!("  flags_{i} = 0b{:b}L\n", v & 0xFF_FFFF)),
            _ => input.push_str(&format!("  color_{i} = #{:06X}\n", v & 0xFF_FFFF)),
        }
    }
    input.push_str(")\n");
    input
}

/// Every input, by name, in the order the benchmark reports them.
pub fn all_inputs() -> Vec<(&'static str, String)> {
    let mut inputs = vec![
        ("small_10kb", generate_synthetic_input(300)),
        ("medium_100kb", generate_synthetic_input(3_000)),
        ("large_1mb", generate_synthetic_input(30_000)),
        ("string_heavy", generate_string_heavy_input(2_000)),
        ("comment_heavy", generate_comment_heavy_input(2_000)),
        ("quickfuncs_heavy", generate_quickfuncs_heavy_input(200)),
        ("whitespace_heavy", generate_whitespace_heavy_input(2_000)),
        ("hex_heavy", generate_hex_heavy_input(4_000)),
    ];
    if let Some(real) = elements_database() {
        inputs.push(("elements_database", real));
    }
    inputs
}

/// The 445 KB chemistry file, or `None` when `mdix_files` is not next to the crate.
pub fn elements_database() -> Option<String> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("mdix_files")
        .join("chemistry_db")
        .join("elements_database.mdix");
    std::fs::read_to_string(path).ok()
}

// ── Drop-in fixtures ──────────────────────────────────────────────────────────

/// The directory the benchmark reads fixtures from: `benches/fixtures/lexer/`.
pub fn fixture_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("benches").join("fixtures").join("lexer")
}

/// The fixtures the benchmark runs: `fixture_inputs_in(&fixture_dir())`.
pub fn fixture_inputs() -> Vec<(String, String)> {
    fixture_inputs_in(&fixture_dir())
}

/// Every `*.mdix` file directly inside `dir`, as `(name, text)`, sorted by path.
///
/// The name is `fixture_` and the file stem with every character other than a letter, a digit, `_`
/// and `-` replaced by `_` (it becomes a Criterion group name, so it has to be a file name too); a
/// name that an earlier file already took gets `_` added until it is free. A file that is not valid
/// UTF-8 or that is empty is skipped with a line on stderr, a directory that does not exist gives
/// no fixtures, and a name that is not an `.mdix` file is ignored (the extension may be in any
/// case).
pub fn fixture_inputs_in(dir: &Path) -> Vec<(String, String)> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut files: Vec<PathBuf> = entries
        .filter_map(|entry| entry.ok())
        .map(|entry| entry.path())
        .filter(|path| {
            path.is_file() && path.extension().map_or(false, |ext| ext.eq_ignore_ascii_case("mdix"))
        })
        .collect();
    files.sort();

    let mut fixtures: Vec<(String, String)> = Vec::new();
    for path in files {
        let stem = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
        let clean: String = stem
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() || c == '_' || c == '-' { c } else { '_' })
            .collect();
        let mut name = format!("fixture_{clean}");
        while fixtures.iter().any(|(taken, _)| *taken == name) {
            name.push('_');
        }
        match std::fs::read_to_string(&path) {
            Ok(text) if text.is_empty() => eprintln!("lexer fixtures: skipping {}: it is empty", path.display()),
            Ok(text) => fixtures.push((name, text)),
            Err(error) => eprintln!("lexer fixtures: skipping {}: {}", path.display(), error),
        }
    }
    fixtures
}
