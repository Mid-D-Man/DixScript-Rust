// ============================================================================
// NOTICE: Full documentation, design decisions, and fix history for this file
// live in docs/dixscript/compiler.md, section "tests/merge_files_quiet.rs"
// ============================================================================
//! `MdixMerger::merge_files` compiles its sources with a silent loader.
//!
//! The merge used to build its loader with `DixLoader::new()`, which writes every log line of
//! every compile to stderr; on the corpus that was about a third of the cost of a merge. The
//! merge now uses `DixLoader::new_silent()`, whose results are the same as the logging loader's.
//!
//! The tests pin that nothing but the logging changed: the merged data is what `merge_all`
//! gives for the same sources, and the error for a source that does not compile or does not
//! exist is the text the loader returns. Whether anything is written to stderr is checked in
//! a child process (this test binary run again for one test, with stderr captured), together
//! with a control that shows the child does see the logging loader's output.
//!
//! Run with: `cargo test --test merge_files_quiet`

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::process::Command;

use dixscript::Runtime::{DixData, DixLoader, DixValue, MdixMergeInput, MdixMerger};

const SOURCE_A: &str = "@DATA(\n  name = \"alpha\"\n  shared = 1\n  only_a = true\n  list = [1, 2]\n)\n";
const SOURCE_B: &str = "@DATA(\n  shared = 2\n  only_b = \"b\"\n  list = [2, 3]\n)\n";
/// Does not compile: the parser recovers from a syntax error, but an enum that is not declared
/// fails semantic analysis.
const BROKEN: &str = "@DATA(\n  x = Color.RED\n)\n";

/// A file in the temp directory that is removed when it goes out of scope.
struct TempSource(PathBuf);

impl TempSource {
    fn new(name: &str, contents: &str) -> Self {
        let path = std::env::temp_dir().join(format!("mdix_merge_quiet_{}_{name}.mdix", std::process::id()));
        std::fs::write(&path, contents).expect("the temp file is written");
        TempSource(path)
    }

    fn path(&self) -> &str {
        self.0.to_str().expect("a utf-8 path")
    }
}

impl Drop for TempSource {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// The flattened map as text with the keys of every object in order: an object is a hash map.
fn canonical(value: &DixValue) -> String {
    match value {
        DixValue::Array(items) => format!("Array[{}]", items.iter().map(canonical).collect::<Vec<_>>().join(", ")),
        DixValue::Tuple(items) => format!("Tuple[{}]", items.iter().map(canonical).collect::<Vec<_>>().join(", ")),
        DixValue::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort();
            let fields: Vec<String> = keys.iter().map(|key| format!("{key:?}: {}", canonical(&map[*key]))).collect();
            format!("Object{{{}}}", fields.join(", "))
        }
        other => format!("{other:?}"),
    }
}

fn flat(data: &DixData) -> BTreeMap<String, String> {
    data.to_hashmap().into_iter().map(|(key, value)| (key, canonical(&value))).collect()
}

#[test]
fn the_merged_data_is_what_merge_all_gives_for_the_same_sources() {
    let a = TempSource::new("a", SOURCE_A);
    let b = TempSource::new("b", SOURCE_B);

    let merged = MdixMerger::new()
        .merge_files_weighted(&[(a.path(), 1.0), (b.path(), 0.5)])
        .expect("the files merge");

    // The same merge, assembled by hand from sources compiled with the logging loader.
    let loader = DixLoader::new();
    let inputs: Vec<MdixMergeInput> = [(a.path(), 1.0), (b.path(), 0.5)]
        .into_iter()
        .map(|(path, weight)| {
            let ast = loader.compile_to_resolved_ast(path).expect("the source compiles");
            MdixMergeInput::new(ast).with_weight(weight).with_label(path.to_string())
        })
        .collect();
    let result = MdixMerger::new().merge_all(inputs);
    assert!(result.is_success, "{:?}", result.errors);
    let expected = DixData::from_ast(result.merged_ast, "1.0.0".to_string(), chrono::Utc::now(), false, false, vec![]);

    let (merged, expected) = (flat(&merged), flat(&expected));
    assert_eq!(merged, expected);
    for key in ["name", "shared", "only_a", "only_b", "list"] {
        assert!(merged.contains_key(key), "the merge has no {key}: {merged:?}");
    }
    // The heavier source wins the shared key.
    assert_eq!(merged["shared"], format!("{:?}", DixValue::Int(1)));
}

#[test]
fn a_source_that_does_not_compile_gives_the_error_the_loader_gives() {
    let good = TempSource::new("good", SOURCE_A);
    let broken = TempSource::new("broken", BROKEN);

    let loader_error = DixLoader::new().compile_to_resolved_ast(broken.path()).expect_err("the source is broken");
    assert!(!loader_error.is_empty());

    let merge_error = MdixMerger::new()
        .merge_files(&[good.path(), broken.path()])
        .expect_err("the merge needs both sources");
    assert_eq!(merge_error, loader_error);
    // The diagnostic that a silent loader does not print is in the error.
    assert!(merge_error.contains("Enum 'Color' not found"), "{merge_error}");
}

#[test]
fn a_missing_file_gives_the_error_the_loader_gives() {
    let good = TempSource::new("present", SOURCE_A);
    let missing = std::env::temp_dir().join(format!("mdix_merge_quiet_{}_missing.mdix", std::process::id()));
    let missing = missing.to_str().unwrap();

    let loader_error = DixLoader::new().compile_to_resolved_ast(missing).expect_err("the file is not there");
    assert!(loader_error.contains(missing), "{loader_error}");

    let merge_error = MdixMerger::new().merge_files(&[good.path(), missing]).expect_err("the file is not there");
    assert_eq!(merge_error, loader_error);
}

// ---- stderr, seen from a child process -----------------------------------------------------

/// Runs only when the parent test below starts this binary again with `MDIX_QUIET_CHILD` set;
/// run on its own it does nothing.
#[test]
fn child_process_work() {
    let Ok(mode) = std::env::var("MDIX_QUIET_CHILD") else { return };
    let a = std::env::var("MDIX_QUIET_A").expect("the parent sets the first path");
    let b = std::env::var("MDIX_QUIET_B").expect("the parent sets the second path");
    match mode.as_str() {
        "merge" => {
            MdixMerger::new().merge_files(&[a.as_str(), b.as_str()]).expect("the files merge");
        }
        "logging_loader" => {
            DixLoader::new().compile_to_resolved_ast(&a).expect("the source compiles");
        }
        other => panic!("unknown mode {other}"),
    }
}

/// The stderr of this binary run again for `child_process_work` in `mode`.
fn child_stderr(mode: &str, a: &TempSource, b: &TempSource) -> String {
    let output = Command::new(std::env::current_exe().expect("the path of the test binary"))
        .args(["--exact", "child_process_work", "--nocapture", "--test-threads=1"])
        .env("MDIX_QUIET_CHILD", mode)
        .env("MDIX_QUIET_A", a.path())
        .env("MDIX_QUIET_B", b.path())
        .output()
        .expect("the child process runs");
    assert!(
        output.status.success(),
        "the child failed in mode {mode}:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stderr).into_owned()
}

#[test]
fn merging_files_writes_nothing_to_stderr() {
    let a = TempSource::new("quiet_a", SOURCE_A);
    let b = TempSource::new("quiet_b", SOURCE_B);

    // The control: the logging loader does write to stderr, so an empty stderr below means
    // something.
    let control = child_stderr("logging_loader", &a, &b);
    assert!(control.contains("[Info]"), "the logging loader wrote nothing to stderr:\n{control}");

    let merge = child_stderr("merge", &a, &b);
    assert!(merge.trim().is_empty(), "the merge wrote to stderr:\n{merge}");
}
