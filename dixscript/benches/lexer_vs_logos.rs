// ============================================================================
// NOTICE: Full documentation, design decisions, and fix history for this file
// live in docs/dixscript/compiler.md, section "benches/lexer_vs_logos.rs"
// ============================================================================
//! Lexer throughput: DixScript's hand-written lexer against a `logos` lexer for the same tokens,
//! and what line and column tracking costs.
//!
//! Every input is timed with these functions, all in bytes per second:
//!
//! - `dixscript`: `Tokenizer::new(..).tokenize()`, as `lexer_throughput` times it. It builds a
//!   `Vec<Token>` with the line, column and (for identifiers, strings, numbers, comments) the
//!   owned text of every token.
//! - `dixscript_compact`: `tokenize_compact()`, a kind, a byte span, a line and a column per token
//!   (20 bytes, no text, no number parsed). The shipped scanner.
//! - `dixscript_compact_to_tokens`: the same, then `to_tokens()`, which builds exactly what
//!   `tokenize` returns. What a caller that still wants rich tokens pays.
//! - `logos_spans`: the `logos` lexer iterated to the end, nothing kept. This is how `logos` is
//!   normally used (a kind and a byte span), so it is the fastest a generated lexer gets, and
//!   it does less than the hand-written one.
//! - `logos_stored`: the `logos` lexer keeping a kind and a span (12 bytes) per token in a `Vec`.
//!   What `dixscript_compact` does apart from line and column, so the fair target for it. The
//!   result is dropped inside the timed region, as for the DixScript functions that return a `Vec`.
//! - `logos_owned`: the `logos` lexer collecting a kind, a start and an owned copy of the text for
//!   every token that has text. Closer to what `dixscript` builds, still without line and column.
//!
//! The line and column study (on unless `LEXER_LINE_COL_STUDY` is `0`, `false` or `off`) adds six
//! functions named `lc_*`, from `benches/support/line_col_model.rs`. They run a stand-in scanner
//! (plain words, numbers, strings, comments and symbols only) with six ways of producing line and
//! column, so that the difference between them is the cost of the strategy and nothing else:
//! `lc_inline_20b` tracks them in the loop, `lc_none_20b` and `lc_none_12b` do not track them (the
//! cost of tracking, and the ceiling), `lc_table_in_scan` and `lc_table_pass` keep a table of
//! newline offsets instead, and `lc_table_all_positions` also finds a position for every token.
//! The stand-in is not the shipped scanner, so read these as a comparison between strategies.
//!
//! Files in `benches/fixtures/lexer/` (see its README) are run as extra inputs named
//! `fixture_<file name>` with the first three functions only: `logos` has no rule for some forms a
//! real file uses (the prefixed constructors), so there is nothing to compare them with, and the
//! line and column stand-in scans a subset of the language. `scripts/lexer_throughput_summary.py`
//! reports them in their own table.
//!
//! `tests/lexer_logos_parity.rs` checks that the two lexers find the same tokens on every input
//! here, that the compact scanner agrees with `tokenize`, and that the six strategies agree with
//! each other. At the start of a run this file writes `lexer_vs_logos_meta.json` next to the
//! Criterion output (byte and token counts per input), which `scripts/lexer_throughput_summary.py`
//! uses to report tokens per second.
//!
//! Run: `cargo bench -p dixscript --bench lexer_vs_logos` (add `-- --quick` for a fast pass).

use criterion::measurement::WallTime;
use criterion::{black_box, criterion_group, criterion_main, BenchmarkGroup, Criterion, Throughput};
use dixscript::Compiler::Core::Config::OperationalSettings;
use dixscript::Compiler::Core::Tokenizer::{RawKind, TokenType, Tokenizer};
use std::path::PathBuf;
use std::time::Duration;

#[path = "support/lexer_inputs.rs"]
mod lexer_inputs;
#[path = "support/line_col_model.rs"]
mod line_col_model;
#[path = "support/logos_lexer.rs"]
mod logos_lexer;

fn dixscript_token_count(input: &str, settings: &OperationalSettings) -> usize {
    Tokenizer::new(input, settings)
        .tokenize()
        .tokens
        .iter()
        .filter(|t| !matches!(t.token_type, TokenType::EndOfFile))
        .count()
}

fn dixscript_compact_token_count(input: &str, settings: &OperationalSettings) -> usize {
    Tokenizer::new(input, settings)
        .tokenize_compact()
        .tokens
        .iter()
        .filter(|t| t.kind != RawKind::Eof)
        .count()
}

/// The line and column study runs unless `LEXER_LINE_COL_STUDY` says otherwise.
fn line_col_study_enabled() -> bool {
    !matches!(
        std::env::var("LEXER_LINE_COL_STUDY").map(|v| v.to_ascii_lowercase()).as_deref(),
        Ok("0") | Ok("false") | Ok("off") | Ok("no")
    )
}

/// Where Criterion writes: `$CARGO_TARGET_DIR/criterion`, else `<workspace>/target/criterion`.
fn criterion_dir() -> PathBuf {
    match std::env::var_os("CARGO_TARGET_DIR") {
        Some(dir) => PathBuf::from(dir).join("criterion"),
        None => PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..").join("target").join("criterion"),
    }
}

fn write_meta(inputs: &[(&'static str, String)], fixtures: &[(String, String)], settings: &OperationalSettings) {
    let mut meta = serde_json::Map::new();
    for (name, input) in inputs {
        meta.insert(
            (*name).to_string(),
            serde_json::json!({
                "bytes": input.len(),
                "dixscript_tokens": dixscript_token_count(input, settings),
                "compact_tokens": dixscript_compact_token_count(input, settings),
                "model_tokens": line_col_model::tokens_inline(input.as_bytes()).len(),
                "logos_tokens": logos_lexer::count_tokens(input),
            }),
        );
    }
    for (name, input) in fixtures {
        meta.insert(
            name.clone(),
            serde_json::json!({
                "bytes": input.len(),
                "dixscript_tokens": dixscript_token_count(input, settings),
                "compact_tokens": dixscript_compact_token_count(input, settings),
                "dixscript_only": true,
            }),
        );
    }
    let dir = criterion_dir();
    if std::fs::create_dir_all(&dir).is_ok() {
        let _ = std::fs::write(
            dir.join("lexer_vs_logos_meta.json"),
            serde_json::to_string_pretty(&serde_json::Value::Object(meta)).unwrap(),
        );
    }
}

/// The three functions every input gets, on the inputs with a `logos` column and on the fixtures.
fn bench_dixscript(group: &mut BenchmarkGroup<'_, WallTime>, input: &str, settings: &OperationalSettings) {
    group.bench_function("dixscript", |b| {
        b.iter(|| black_box(Tokenizer::new(black_box(input), settings).tokenize()));
    });
    group.bench_function("dixscript_compact", |b| {
        b.iter(|| black_box(Tokenizer::new(black_box(input), settings).tokenize_compact()));
    });
    group.bench_function("dixscript_compact_to_tokens", |b| {
        b.iter(|| black_box(Tokenizer::new(black_box(input), settings).tokenize_compact().to_tokens()));
    });
}

fn lexer_vs_logos(c: &mut Criterion) {
    let settings = OperationalSettings::default();
    let inputs = lexer_inputs::all_inputs();
    let fixtures = lexer_inputs::fixture_inputs();
    let study = line_col_study_enabled();
    write_meta(&inputs, &fixtures, &settings);

    for (name, input) in &inputs {
        let mut group = c.benchmark_group(format!("lexer_vs_logos/{}", name));
        group.throughput(Throughput::Bytes(input.len() as u64));
        group.warm_up_time(Duration::from_secs(1));
        group.measurement_time(Duration::from_secs(4));

        bench_dixscript(&mut group, input, &settings);
        group.bench_function("logos_spans", |b| {
            b.iter(|| black_box(logos_lexer::count_tokens(black_box(input))));
        });
        group.bench_function("logos_stored", |b| {
            b.iter(|| black_box(logos_lexer::stored_tokens(black_box(input))));
        });
        group.bench_function("logos_owned", |b| {
            b.iter(|| black_box(logos_lexer::owned_tokens(black_box(input))));
        });
        if study {
            let bytes = input.as_bytes();
            group.bench_function("lc_inline_20b", |b| b.iter(|| black_box(line_col_model::inline_20(black_box(bytes)))));
            group.bench_function("lc_none_20b", |b| b.iter(|| black_box(line_col_model::none_20(black_box(bytes)))));
            group.bench_function("lc_none_12b", |b| b.iter(|| black_box(line_col_model::none_12(black_box(bytes)))));
            group.bench_function("lc_table_in_scan", |b| b.iter(|| black_box(line_col_model::table_in_scan(black_box(bytes)))));
            group.bench_function("lc_table_pass", |b| b.iter(|| black_box(line_col_model::table_pass(black_box(bytes)))));
            group.bench_function("lc_table_all_positions", |b| {
                b.iter(|| black_box(line_col_model::table_all_positions(black_box(bytes))))
            });
        }
        group.finish();
    }

    for (name, input) in &fixtures {
        let mut group = c.benchmark_group(format!("lexer_vs_logos/{}", name));
        group.throughput(Throughput::Bytes(input.len() as u64));
        group.warm_up_time(Duration::from_secs(1));
        group.measurement_time(Duration::from_secs(4));
        bench_dixscript(&mut group, input, &settings);
        group.finish();
    }
}

criterion_group!(benches, lexer_vs_logos);
criterion_main!(benches);
