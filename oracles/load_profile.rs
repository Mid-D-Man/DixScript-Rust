// UNTRACKED profiling harness. Never commit.
use dixscript::Compiler::Core::Config::OperationalSettings;
use dixscript::Compiler::Core::Tokenizer::Tokenizer;
use dixscript::Runtime::{DixConverter, DixLoader};
use std::time::Instant;

use dixscript::Compiler::Core::Tokenizer::TokenizationResult;
trait TokExt { fn tokenize_via_env(self) -> TokenizationResult; }
impl TokExt for Tokenizer<'_> {
    /// COMPACT=1 runs the compact scanner and converts; otherwise the full scanner.
    fn tokenize_via_env(self) -> TokenizationResult {
        if std::env::var_os("COMPACT").is_some() { self.tokenize_compact().to_tokens() } else { Tokenizer::tokenize(self) }
    }
}

fn med(v: &mut Vec<f64>) -> (f64, f64) {
    v.sort_by(|a, b| a.partial_cmp(b).unwrap());
    (v[0], v[v.len() / 2])
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let mode = args[1].as_str();
    let path = args[2].as_str();
    match mode {
        "tokenize" => {
            let src = std::fs::read_to_string(path).unwrap();
            let s = OperationalSettings::default();
            let r = Tokenizer::new(&src, &s).tokenize_via_env();
            println!("tokens {}", r.tokens.len());
        }
        "tokenizec" => {
            // compact scan only, no conversion back to tokens
            let src = std::fs::read_to_string(path).unwrap();
            let s = OperationalSettings::default();
            let r = Tokenizer::new(&src, &s).tokenize_compact();
            println!("compact tokens {}", r.tokens.len());
        }
        "document" => {
            let d = DixLoader::new_silent().compile_to_document(path).unwrap();
            std::mem::forget(d);
            println!("ok");
        }
        "loud" => {
            let l = DixLoader::new();
            let r = l.compile_to_document(path);
            println!("ok={}", r.is_ok());
        }
        "tokhash" => {
            use dixscript::Compiler::Core::Config::operational_settings::ErrorHandlingStrategy;
            use dixscript::ErrorManager::ErrorManager;
            fn fnv(h: &mut u64, s: &str) {
                for b in s.bytes() { *h ^= b as u64; *h = h.wrapping_mul(0x100000001b3); }
            }
            let list = std::fs::read_to_string(path).unwrap();
            for p in list.lines() {
                let bytes = std::fs::read(p).unwrap();
                let utf8 = std::str::from_utf8(&bytes).ok();
                for (sname, strat) in [("continue", ErrorHandlingStrategy::Continue), ("halt", ErrorHandlingStrategy::Halt)] {
                    let mut st = OperationalSettings::default();
                    st.error_handling_strategy = strat;
                    for variant in ["bytes", "str"] {
                        if variant == "str" && utf8.is_none() { continue; }
                        let em = ErrorManager::new_isolated_silent();
                        em.update_settings(st.clone());
                        let r = if variant == "bytes" {
                            Tokenizer::new_with_error_manager_from_bytes(&bytes, &st, em.clone()).tokenize_via_env()
                        } else {
                            Tokenizer::new_with_error_manager(utf8.unwrap(), &st, em.clone()).tokenize_via_env()
                        };
                        let mut ht: u64 = 0xcbf29ce484222325;
                        for t in &r.tokens { fnv(&mut ht, &format!("{:?}|{}|{}|{:?};", t.token_type, t.line, t.column, t.section)); }
                        let mut hm: u64 = 0xcbf29ce484222325;
                        fnv(&mut hm, &format!("{:?}{:?}{:?}", r.metadata, r.prefixed_constructors, r.static_calls));
                        let mut he: u64 = 0xcbf29ce484222325;
                        for e in em.get_lexical_errors() {
                            fnv(&mut he, &format!("{:?}|{}|{}|{}|{:?}|{:?}|{:?}|{:?};", e.error_type, e.message, e.line, e.column, e.suggestion, e.source_line, e.error_indicator, e.severity));
                        }
                        fnv(&mut he, &format!("{}{}", em.has_errors(), em.should_terminate_parsing()));
                        println!("{} {}-{} tokens={} tok={:016x} meta={:016x} err={:016x}", p, variant, sname, r.tokens.len(), ht, hm, he);
                    }
                }
            }
        }
        "tokexh" => {
            use dixscript::ErrorManager::ErrorManager;
            let maxlen: usize = args[2].parse().unwrap();
            let random_n: usize = args[3].parse().unwrap();
            let alphabet: Vec<u8> = b"abtr019xeELTZ-+._:(){}\"'`\\\n \t#@$/*=<>,\x80\xff".to_vec();
            let st = OperationalSettings::default();
            fn fnv(h: &mut u64, s: &str) { for b in s.bytes() { *h ^= b as u64; *h = h.wrapping_mul(0x100000001b3); } }
            let one = |input: &[u8], acc: &mut u64| {
                let em = ErrorManager::new_isolated_silent();
                let r = Tokenizer::new_with_error_manager_from_bytes(input, &st, em.clone()).tokenize_via_env();
                for t in &r.tokens { fnv(acc, &format!("{:?}|{}|{}|{:?};", t.token_type, t.line, t.column, t.section)); }
                fnv(acc, &format!("E{}", em.get_lexical_errors().len()));
                if let Ok(txt) = std::str::from_utf8(input) {
                    let em2 = ErrorManager::new_isolated_silent();
                    let r2 = Tokenizer::new_with_error_manager(txt, &st, em2.clone()).tokenize_via_env();
                    for t in &r2.tokens { fnv(acc, &format!("{:?}|{}|{}|{:?};", t.token_type, t.line, t.column, t.section)); }
                    fnv(acc, &format!("E{}", em2.get_lexical_errors().len()));
                }
            };
            for prefix in ["", "@QUICKFUNCS(", "@RAW(content -> "] {
                let pmax = if prefix.is_empty() { maxlen } else { maxlen.min(3) };
                for len in 0..=pmax {
                    let mut acc: u64 = 0xcbf29ce484222325;
                    let mut count = 0u64;
                    let mut idx = vec![0usize; len];
                    loop {
                        let mut input: Vec<u8> = prefix.as_bytes().to_vec();
                        for &i in &idx { input.push(alphabet[i]); }
                        one(&input, &mut acc);
                        count += 1;
                        let mut k = 0;
                        while k < len { idx[k] += 1; if idx[k] < alphabet.len() { break; } idx[k] = 0; k += 1; }
                        if k == len { break; }
                    }
                    println!("prefix={:?} len={} count={} hash={:016x}", prefix, len, count, acc);
                }
            }
            let mut x: u64 = 0x9E3779B97F4A7C15;
            let mut next = || { x ^= x << 13; x ^= x >> 7; x ^= x << 17; x };
            let mut acc: u64 = 0xcbf29ce484222325;
            for _ in 0..random_n {
                let len = 5 + (next() % 28) as usize;
                let mut input = Vec::with_capacity(len);
                for _ in 0..len { input.push(alphabet[(next() % alphabet.len() as u64) as usize]); }
                one(&input, &mut acc);
            }
            println!("random count={} hash={:016x}", random_n, acc);
        }
        "dumptok" => {
            let bytes = std::fs::read(path).unwrap();
            let s = OperationalSettings::default();
            let em = dixscript::ErrorManager::ErrorManager::new_isolated_silent();
            let r = Tokenizer::new_with_error_manager_from_bytes(&bytes, &s, em.clone()).tokenize_via_env();
            for t in &r.tokens { println!("{:?}|{}|{}|{:?}", t.token_type, t.line, t.column, t.section); }
            println!("{:?}", r.metadata);
            for e in em.get_lexical_errors() { println!("ERR {:?}|{}|{}|{}", e.error_type, e.message, e.line, e.column); }
        }
        "resolved" => {
            let a = DixLoader::new_silent().compile_to_resolved_ast(path).unwrap();
            std::mem::forget(a);
            println!("ok");
        }
        "gen" => {
            let out = args[3].as_str();
            let a = DixLoader::new_silent().compile_to_resolved_ast(path).unwrap();
            let c = DixConverter::new();
            std::fs::write(format!("{out}/e.json"), c.to_json(&a, false).unwrap()).unwrap();
            #[cfg(feature = "toml-support")]
            std::fs::write(format!("{out}/e.toml"), c.to_toml(&a).unwrap()).unwrap();
            println!("written");
        }
        "parsejson" => {
            let t = std::fs::read_to_string(path).unwrap();
            let v: serde_json::Value = serde_json::from_str(&t).unwrap();
            std::mem::forget(v);
            println!("ok");
        }
        #[cfg(feature = "toml-support")]
        "parsetoml" => {
            let t = std::fs::read_to_string(path).unwrap();
            let v: toml::Value = toml::from_str(&t).unwrap();
            std::mem::forget(v);
            println!("ok");
        }
        // time <mdix> <json> <toml> <iters>
        "time" => {
            let json_p = args[3].as_str();
            let toml_p = args[4].as_str();
            let iters: usize = args[5].parse().unwrap();
            let src = std::fs::read_to_string(path).unwrap();
            let jt = std::fs::read_to_string(json_p).unwrap();
            let tt = std::fs::read_to_string(toml_p).unwrap();
            let s = OperationalSettings::default();
            let mut rows: Vec<(&str, Vec<f64>)> = vec![
                ("lex only (main file)", vec![]),
                ("compile_to_document", vec![]),
                ("compile_to_resolved_ast", vec![]),
                ("serde_json::Value", vec![]),
                ("toml::Value", vec![]),
            ];
            for _ in 0..iters {
                let t = Instant::now();
                let r = Tokenizer::new(&src, &s).tokenize_via_env();
                std::hint::black_box(&r);
                rows[0].1.push(t.elapsed().as_secs_f64() * 1e3);
                drop(r);

                let t = Instant::now();
                let d = DixLoader::new_silent().compile_to_document(path).unwrap();
                std::hint::black_box(&d);
                rows[1].1.push(t.elapsed().as_secs_f64() * 1e3);
                drop(d);

                let t = Instant::now();
                let a = DixLoader::new_silent().compile_to_resolved_ast(path).unwrap();
                std::hint::black_box(&a);
                rows[2].1.push(t.elapsed().as_secs_f64() * 1e3);
                drop(a);

                let t = Instant::now();
                let v: serde_json::Value = serde_json::from_str(&jt).unwrap();
                std::hint::black_box(&v);
                rows[3].1.push(t.elapsed().as_secs_f64() * 1e3);
                drop(v);

                #[cfg(feature = "toml-support")]
                {
                    let t = Instant::now();
                    let v: toml::Value = toml::from_str(&tt).unwrap();
                    std::hint::black_box(&v);
                    rows[4].1.push(t.elapsed().as_secs_f64() * 1e3);
                    drop(v);
                }
            }
            println!("source bytes {}  json bytes {}  toml bytes {}", src.len(), jt.len(), tt.len());
            for (name, v) in rows.iter_mut() {
                if v.is_empty() { continue; }
                let (mn, md) = med(v);
                println!("{name:28} min {mn:9.3} ms  median {md:9.3} ms");
            }
        }
        _ => eprintln!("unknown mode"),
    }
}
