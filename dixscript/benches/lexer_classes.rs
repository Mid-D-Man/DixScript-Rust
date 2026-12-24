// ============================================================================
// NOTICE: Full documentation, design decisions, and fix history for this file
// live in docs/dixscript/compiler.md, section "benches/lexer_classes.rs"
// ============================================================================
//! Each token class on its own: DixScript's compact lexer against logos.
//!
//! The content is random (with a fixed seed), so the branch predictor cannot learn it,
//! as it can a small file lexed over and over.
//!
//! ```text
//! cargo bench -p dixscript --bench lexer_classes --features fast-lexer
//! ```

#[allow(dead_code)]
#[path = "support/logos_lexer.rs"]
mod logos_lexer;

use criterion::{criterion_group, criterion_main, Criterion, Throughput};
use dixscript::Compiler::Core::Config::OperationalSettings;
use dixscript::Compiler::Core::Tokenizer::Tokenizer;
use std::hint::black_box;
use std::time::Duration;

const TOKENS: usize = 20_000;
const CLASSES: [&str; 16] = [
    "symbol", "ident", "keyword", "int", "double", "float", "hexcolor", "date",
    "timestamp", "hexint", "binint", "arith", "operator", "string", "comment", "indent",
];

/// xorshift64*: random enough for benchmark content, with no extra dependency.
struct Rng(u64);

impl Rng {
    fn below(&mut self, n: u64) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D) % n
    }

    fn pick(&mut self, items: &[&'static str]) -> String {
        items[self.below(items.len() as u64) as usize].to_string()
    }

    fn name(&mut self) -> String {
        const REST: &[u8] = b"abcdefghijklmnopqrstuvwxyz_0123456789";
        let mut s = String::from((b'a' + self.below(26) as u8) as char);
        for _ in 0..=self.below(12) {
            s.push(REST[self.below(REST.len() as u64) as usize] as char);
        }
        s
    }

    /// A number of one to `digits` digits.
    fn number(&mut self, digits: u64) -> u64 {
        let low = 10u64.pow(self.below(digits) as u32);
        low + self.below(low * 9)
    }

    fn date(&mut self) -> String {
        let (y, m, d) = (1990 + self.below(40), 1 + self.below(12), 1 + self.below(28));
        format!("{y:04}-{m:02}-{d:02}")
    }
}

fn token(class: &str, r: &mut Rng) -> String {
    match class {
        "symbol" => r.pick(&["=", ",", ":", "(", ")", "[", "]", "{", "}"]),
        "ident" => r.name(),
        "keyword" => r.pick(&["true", "false", "null", "ret", "if", "else"]),
        "int" => r.number(6).to_string(),
        "double" => format!("{}.{}", r.number(3), r.number(5)),
        "float" => format!("{}.{}f", r.number(3), r.number(2)),
        "hexcolor" => format!("#{:06X}", r.below(1 << 24)),
        "date" => r.date(),
        "timestamp" => format!("{}T{:02}:{:02}:00Z", r.date(), r.below(24), r.below(60)),
        "hexint" => {
            let bits = 4 + r.below(28);
            format!("0x{:x}", r.below(1u64 << bits))
        }
        "binint" => {
            let bits = 4 + r.below(17);
            format!("0b{:b}", r.below(1u64 << bits))
        }
        "arith" => r.pick(&["+", "-", "*", "/"]),
        "operator" => r.pick(&["==", "!=", "<=", ">=", "&&", "||"]),
        "string" => format!("\"{} {}\"", r.name(), r.name()),
        "comment" => format!("// {} {} {}\n", r.name(), r.name(), r.name()),
        _ => format!("\n{}a", " ".repeat(2 + r.below(7) as usize)),
    }
}

fn input(class: &str) -> String {
    let mut r = Rng(0x9E37_79B9_7F4A_7C15);
    let mut body = String::new();
    for i in 0..TOKENS {
        body.push_str(&token(class, &mut r));
        body.push(if i % 10 == 9 { '\n' } else { ' ' });
    }
    format!("@CONFIG(\n  version -> \"1.0.0\"\n)\n\n@DATA(\n{body}\n)\n")
}

fn classes(c: &mut Criterion) {
    let settings = OperationalSettings::default();
    for class in CLASSES {
        let src = input(class);
        let mut group = c.benchmark_group(format!("class/{class}"));
        group.throughput(Throughput::Bytes(src.len() as u64));
        group.sample_size(30);
        group.warm_up_time(Duration::from_millis(500));
        group.measurement_time(Duration::from_secs(2));
        group.bench_function("logos_stored", |b| b.iter(|| logos_lexer::stored_tokens(black_box(&src))));
        group.bench_function("dixscript_compact", |b| {
            b.iter(|| Tokenizer::new(black_box(&src), &settings).tokenize_compact())
        });
        group.finish();
    }
}

criterion_group!(benches, classes);
criterion_main!(benches);
