// ============================================================================
// NOTICE: Full documentation, design decisions, and fix history for this file
// live in docs/dixscript/compiler.md, section "benches/lexer_vs_logos.rs"
// ============================================================================
//! Lexer throughput: DixScript's hand-written lexer against a `logos` lexer for the same tokens.
//!
//! Three things are timed on every input, all in bytes per second:
//!
//! - `dixscript`: `Tokenizer::new(..).tokenize()`, as `lexer_throughput` times it. It builds a
//!   `Vec<Token>` with the line, column and (for identifiers, strings, numbers, comments) the
//!   owned text of every token.
//! - `logos_spans`: the `logos` lexer iterated to the end, nothing kept. This is how `logos` is
//!   normally used (a kind and a byte span), so it is the fastest a generated lexer gets, and
//!   it does less than the hand-written one.
//! - `logos_owned`: the `logos` lexer collecting a kind, a start and an owned copy of the text for
//!   every token that has text. Closer to what `dixscript` builds, still without line and column.
//!
//! `tests/lexer_logos_parity.rs` checks that the two lexers find the same tokens on every input
//! here. At the start of a run this file writes `lexer_vs_logos_meta.json` next to the Criterion
//! output (byte and token counts per input), which `scripts/lexer_throughput_summary.py` uses to
//! report tokens per second.
//!
//! Run: `cargo bench -p dixscript --bench lexer_vs_logos` (add `-- --quick` for a fast pass).

use criterion::{black_box, criterion_group, criterion_main, Criterion, Throughput};
use dixscript::Compiler::Core::Config::OperationalSettings;
use dixscript::Compiler::Core::Tokenizer::{TokenType, Tokenizer};
use std::path::PathBuf;
use std::time::Duration;

#[path = "support/lexer_inputs.rs"]
mod lexer_inputs;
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

/// Where Criterion writes: `$CARGO_TARGET_DIR/criterion`, else `<workspace>/target/criterion`.
fn criterion_dir() -> PathBuf {
    match std::env::var_os("CARGO_TARGET_DIR") {
        Some(dir) => PathBuf::from(dir).join("criterion"),
        None => PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..").join("target").join("criterion"),
    }
}

fn write_meta(inputs: &[(&'static str, String)], settings: &OperationalSettings) {
    let mut meta = serde_json::Map::new();
    for (name, input) in inputs {
        meta.insert(
            (*name).to_string(),
            serde_json::json!({
                "bytes": input.len(),
                "dixscript_tokens": dixscript_token_count(input, settings),
                "logos_tokens": logos_lexer::count_tokens(input),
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

fn lexer_vs_logos(c: &mut Criterion) {
    let settings = OperationalSettings::default();
    let inputs = lexer_inputs::all_inputs();
    write_meta(&inputs, &settings);

    for (name, input) in &inputs {
        let mut group = c.benchmark_group(format!("lexer_vs_logos/{}", name));
        group.throughput(Throughput::Bytes(input.len() as u64));
        group.warm_up_time(Duration::from_secs(1));
        group.measurement_time(Duration::from_secs(4));

        group.bench_function("dixscript", |b| {
            b.iter(|| black_box(Tokenizer::new(black_box(input), &settings).tokenize()));
        });
        group.bench_function("logos_spans", |b| {
            b.iter(|| black_box(logos_lexer::count_tokens(black_box(input))));
        });
        group.bench_function("logos_owned", |b| {
            b.iter(|| black_box(logos_lexer::owned_tokens(black_box(input))));
        });
        group.finish();
    }
}

criterion_group!(benches, lexer_vs_logos);
criterion_main!(benches);
