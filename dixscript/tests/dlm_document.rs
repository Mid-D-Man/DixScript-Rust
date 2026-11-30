// ============================================================================
// NOTICE: Full documentation, design decisions, and fix history for this file
// live in docs/dixscript/compiler.md, section "tests/dlm_document.rs"
// ============================================================================
//! The DLM pipeline and the Enhanced auditor work on an arena `Document`, and the owned
//! entry points are their oracle.
//!
//! `DLMPipelineExecutor::execute`, `EnhancedAuditor::new` and `IAuditor::start_audit` still
//! take an owned `DixScript` and run the original code; `execute_document`,
//! `EnhancedAuditor::new_document` and `IAuditor::start_audit_document` are the document
//! versions. Over the same tree the two have to agree on everything an outside reader can see:
//! whether the run succeeded, what it reported, the files it wrote (with the random parts of
//! them masked) and the security section it left on the tree. The loader paths that now hand
//! the document to the executor, `compile_with_dlm_from_str` and `load_text`, are checked by
//! decrypting what they wrote and comparing it with the data of the plain compile.

#![cfg(all(feature = "dlm", feature = "dlm-auditor", feature = "dlm-compressor", feature = "aes256-support"))]

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

use dixscript::Compiler::AST::arena::{DocSecurity, Document};
use dixscript::Compiler::AST::DixScript;
use dixscript::Compiler::Core::BinarySerialization::{BinaryPacker, BinaryUnpacker};
use dixscript::Compiler::Core::Config::DebugMode;
use dixscript::Compiler::DLM::Auditor::{AuditResult, AuditorResult, EnhancedAuditor, IAuditor};
use dixscript::Compiler::DLM::DLMPipelineExecutor;
use dixscript::Compiler::Utilities::SecurityUtilities;
use dixscript::Runtime::{DixData, DixLoadOptions, DixLoader, DixValue};
use regex::Regex;

/// The corpus sources whose encryption does not need a password, with their file names.
const KEYFILE_SOURCES: &[&str] = &[
    "01_gzip",
    "07_diy_audit",
    "08_enhanced_audit",
    "11_enum_only_gzip",
    "12_enum_only_aes256",
    "13_enum_only_gzip_aes256",
    "security_01_keyfile_aes256",
    "security_03_keyfile_gzip_aes256",
];

fn corpus_path(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../mdix_files/tests/dlm").join(format!("{name}.mdix"))
}

/// A scratch directory that is emptied first and removed on drop. The files the DLM modules
/// write are locked read-only, so the files are made writable before they are deleted.
struct Scratch(PathBuf);

impl Scratch {
    fn new(tag: &str) -> Scratch {
        static COUNTER: AtomicUsize = AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!(
            "dixscript_dlm_document_{}_{}_{}",
            tag,
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        Scratch::clear(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Scratch(dir)
    }

    fn clear(dir: &Path) {
        if let Ok(entries) = std::fs::read_dir(dir) {
            for entry in entries.flatten() {
                let mut permissions = entry.metadata().unwrap().permissions();
                #[allow(clippy::permissions_set_readonly_false)]
                permissions.set_readonly(false);
                let _ = std::fs::set_permissions(entry.path(), permissions);
            }
        }
        let _ = std::fs::remove_dir_all(dir);
    }

    /// Empties the directory and recreates it, so a second run starts from nothing at the
    /// same path, which the key file records.
    fn reset(&self) {
        Scratch::clear(&self.0);
        std::fs::create_dir_all(&self.0).unwrap();
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        Scratch::clear(&self.0);
    }
}

/// The text of a file the DLM modules wrote, with what changes from run to run masked: times,
/// uuids, the compilation id, the key and the iv.
fn normalise(text: &str) -> String {
    let rules: [(&str, &str); 7] = [
        (r"\d{4}-\d{2}-\d{2}[T ][\d:.]+(Z|[+-]\d\d:\d\d)?", "<time>"),
        (r"[0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{12}", "<uuid>"),
        (r#"(compilation_id\s*->\s*)"[0-9a-f]+""#, r#"$1"<id>""#),
        (r#"(iv\s*->\s*)"[^"]*""#, r#"$1"<iv>""#),
        (r#"(key_data\s*->\s*)"[^"]*""#, r#"$1"<key>""#),
        (r"(execution_time_ms\s*->\s*)[\d.]+", "${1}<ms>"),
        (r"(duration[a-z_]*\s*->\s*)[\d.]+", "${1}<ms>"),
    ];
    let mut text = text.to_string();
    for (pattern, replacement) in rules {
        text = Regex::new(pattern).unwrap().replace_all(&text, replacement).into_owned();
    }
    text
}

/// The `diff=` part of every `changes_summary` an audit file records, oldest first.
fn diffs(audit: &str) -> Vec<String> {
    Regex::new(r#"changes_summary\s*->\s*"(diff=[^|"]*[^ |"])"#)
        .unwrap()
        .captures_iter(audit)
        .map(|c| c[1].trim().to_string())
        .collect()
}

/// The text with the snapshot of the tree masked. Two separate compiles list the `@CONFIG`
/// entries in a different order, which changes the bytes of a snapshot and nothing else.
fn without_snapshots(text: &str) -> String {
    Regex::new(r#"ast_snapshot="[A-Za-z0-9+/=]*""#)
        .unwrap()
        .replace_all(text, r#"ast_snapshot="<snapshot>""#)
        .into_owned()
}

/// Standard base64 decoding for the snapshot in an audit file.
fn unbase64(text: &str) -> Vec<u8> {
    let value = |c: u8| -> u32 {
        match c {
            b'A'..=b'Z' => (c - b'A') as u32,
            b'a'..=b'z' => (c - b'a') as u32 + 26,
            b'0'..=b'9' => (c - b'0') as u32 + 52,
            b'+' => 62,
            b'/' => 63,
            _ => panic!("not base64: {}", c as char),
        }
    };
    let digits: Vec<u8> = text.bytes().filter(|&c| c != b'=').collect();
    let mut out = Vec::new();
    for chunk in digits.chunks(4) {
        let n = chunk.iter().enumerate().fold(0u32, |n, (i, &c)| n | value(c) << (18 - 6 * i));
        for i in 0..chunk.len() - 1 {
            out.push((n >> (16 - 8 * i)) as u8);
        }
    }
    out
}

/// The tree the audit file's last snapshot holds, as `Debug` text of everything except
/// `@CONFIG`, whose entries two separate compiles list in a different order.
fn snapshot_tree(audit: &str) -> String {
    let snapshot = Regex::new(r#"ast_snapshot="([A-Za-z0-9+/=]+)""#)
        .unwrap()
        .captures_iter(audit)
        .last()
        .expect("a snapshot in the audit file")[1]
        .to_string();
    let unpacked = BinaryUnpacker::new().unpack(&unbase64(&snapshot));
    assert!(unpacked.is_success, "the snapshot does not unpack: {:?}", unpacked.errors);
    let ast = unpacked.ast.expect("a tree");
    format!("data: {:?}\nenums: {:?}\nsecurity: {:?}", ast.data, ast.enums, ast.security)
}

/// The first line where two texts differ, for an assertion message.
fn first_difference(a: &str, b: &str) -> String {
    for (i, (x, y)) in a.lines().zip(b.lines()).enumerate() {
        if x != y {
            let cut = |line: &str| line.chars().take(200).collect::<String>();
            return format!("line {}:\n  left:  {}\n  right: {}", i + 1, cut(x), cut(y));
        }
    }
    format!("one text is a prefix of the other ({} and {} lines)", a.lines().count(), b.lines().count())
}

/// What a pipeline run did, in the terms an outside reader sees.
#[derive(Debug, PartialEq)]
struct Run {
    is_success: bool,
    errors: Vec<String>,
    warnings: usize,
    executed_modules: Vec<String>,
    processed_size: usize,
    original_size: usize,
    /// Every file in the output directory: the normalised text for text files, the length for
    /// the encrypted file, whose bytes are random.
    files: BTreeMap<String, String>,
    /// The tree's security section after the run, as `Debug` text.
    security_after: String,
}

fn read_files(dir: &Path) -> BTreeMap<String, String> {
    let mut files = BTreeMap::new();
    for entry in std::fs::read_dir(dir).unwrap().flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let bytes = std::fs::read(entry.path()).unwrap();
        let text = if name.ends_with(".enc") {
            format!("<{} encrypted bytes>", bytes.len())
        } else {
            normalise(&String::from_utf8_lossy(&bytes))
        };
        files.insert(name, text);
    }
    files
}

/// The tree a run works on, as an owned tree and as a document made from the same compile.
struct Trees {
    document: Document,
    owned: DixScript,
}

fn compile(name: &str) -> (String, Trees) {
    let source = std::fs::read_to_string(corpus_path(name)).unwrap_or_else(|e| panic!("{name}: {e}"));
    let document = DixLoader::new_silent()
        .compile_to_document(&corpus_path(name).to_string_lossy())
        .unwrap_or_else(|e| panic!("{name} does not compile: {e}"));
    let owned = document.export();
    (source, Trees { document, owned })
}

/// Gives the document the default security section, as the loader does before it packs.
fn with_default_security(document: &mut Document) {
    let ensured = SecurityUtilities::ensure_valid_security_section(
        document.security.as_ref().map(|section| section.export(&document.arena)),
        document.dlm.as_ref(),
    );
    document.security = Some(DocSecurity::from_owned(&mut document.arena, &ensured));
}

/// Runs the pipeline over `trees` once in `scratch`, through the owned or the document entry
/// point, after writing `source` there as the source file.
fn run_pipeline(scratch: &Scratch, name: &str, source: &str, trees: &Trees, document: bool, binary: &[u8]) -> Run {
    scratch.reset();
    let source_path = scratch.0.join(format!("{name}.mdix"));
    std::fs::write(&source_path, source).unwrap();
    let executor = DLMPipelineExecutor::new(&source_path, &scratch.0, DebugMode::Off);

    let (result, security_after) = if document {
        let mut tree = trees.document.clone();
        let result = executor.execute_document(&mut tree, binary.to_vec());
        let security = tree.security.as_ref().map(|section| section.export(&tree.arena));
        (result, format!("{security:?}"))
    } else {
        let mut tree = trees.owned.clone();
        let result = executor.execute(&mut tree, binary.to_vec());
        (result, format!("{:?}", tree.security))
    };

    let mut files = read_files(&scratch.0);
    // The key file records where the source is, and `read_files` has already masked what varies.
    files.remove(&format!("{name}.mdix"));
    Run {
        is_success: result.is_success,
        errors: result.errors,
        warnings: result.warnings.len(),
        executed_modules: result.executed_modules,
        processed_size: result.processed_size,
        original_size: result.original_size,
        files,
        security_after: normalise(&security_after),
    }
}

// ---------------------------------------------------------------------------------------------
// The executor
// ---------------------------------------------------------------------------------------------

#[test]
fn execute_document_does_what_execute_does_over_the_corpus() {
    let scratch = Scratch::new("executor");
    let (mut with_files, mut with_encryption, mut with_audit) = (0, 0, 0);
    for name in KEYFILE_SOURCES {
        let (source, mut trees) = compile(name);
        // The loader's flow: the default security section first, then pack, then execute.
        with_default_security(&mut trees.document);
        trees.owned = trees.document.export();
        let packed = BinaryPacker::new().pack_document(&trees.document);
        assert!(packed.is_success, "{name}: {:?}", packed.errors);

        let owned = run_pipeline(&scratch, name, &source, &trees, false, &packed.binary_data);
        let document = run_pipeline(&scratch, name, &source, &trees, true, &packed.binary_data);
        assert!(owned.is_success, "{name}: the owned run should succeed: {:?}", owned.errors);
        assert_eq!(owned, document, "{name}");

        with_files += usize::from(!owned.files.is_empty());
        with_encryption += usize::from(owned.files.keys().any(|f| f.ends_with(".key")));
        with_audit += usize::from(owned.files.keys().any(|f| f.ends_with(".au")));
    }
    // The corpus has to reach every kind of output this test claims to compare.
    assert_eq!(with_files, KEYFILE_SOURCES.len(), "every run writes a file");
    assert!(with_encryption >= 5, "only {with_encryption} runs wrote a key file");
    assert!(with_audit >= 2, "only {with_audit} runs wrote an audit file");
}

#[test]
fn execute_document_gives_the_document_the_security_section_execute_gives_the_tree() {
    // No default security section is put on the tree first, so the executor's own
    // `ensure_valid_security_section` runs for the encryptor. Each source runs twice: as the
    // compile left it, and with its security section removed so that the executor has to
    // create one.
    let scratch = Scratch::new("security");
    let (mut created, mut kept) = (0, 0);
    for name in KEYFILE_SOURCES {
        for strip in [false, true] {
            let (source, mut trees) = compile(name);
            if strip {
                trees.document.security = None;
                trees.owned.security = None;
            }
            let had_security = trees.document.security.is_some();
            let packed = BinaryPacker::new().pack_document(&trees.document);
            assert!(packed.is_success, "{name}: {:?}", packed.errors);

            let owned = run_pipeline(&scratch, name, &source, &trees, false, &packed.binary_data);
            let document = run_pipeline(&scratch, name, &source, &trees, true, &packed.binary_data);
            assert_eq!(owned, document, "{name} (security removed: {strip})");

            let has_encryptor = owned.executed_modules.iter().any(|m| m.starts_with("DEncryptor"));
            if has_encryptor && !had_security {
                created += 1;
                assert!(owned.security_after.starts_with("Some("), "{name}: {}", owned.security_after);
            }
            if has_encryptor && had_security {
                kept += 1;
            }
        }
    }
    assert!(created >= 4, "only {created} runs had the executor create a security section");
    assert!(kept >= 1, "no run had a security section of its own");
}

// ---------------------------------------------------------------------------------------------
// The Enhanced auditor
// ---------------------------------------------------------------------------------------------

#[derive(Clone, Copy, Debug)]
enum Edit {
    PopData,
    PopConfig,
    PopSecurity,
    DropEnums,
    DropSecurity,
    DropDlm,
    Nothing,
}

impl Edit {
    fn owned(self, ast: &mut DixScript) {
        match self {
            Edit::PopData => { ast.data.as_mut().unwrap().entries.pop(); }
            Edit::PopConfig => { ast.config.as_mut().unwrap().entries.pop(); }
            Edit::PopSecurity => { ast.security.as_mut().unwrap().entries.pop(); }
            Edit::DropEnums => ast.enums = None,
            Edit::DropSecurity => ast.security = None,
            Edit::DropDlm => ast.dlm = None,
            Edit::Nothing => {}
        }
    }

    fn document(self, document: &mut Document) {
        match self {
            Edit::PopData => { document.data.as_mut().unwrap().entries.pop(); }
            Edit::PopConfig => { document.config.as_mut().unwrap().entries.pop(); }
            Edit::PopSecurity => { document.security.as_mut().unwrap().entries.pop(); }
            Edit::DropEnums => document.enums = None,
            Edit::DropSecurity => document.security = None,
            Edit::DropDlm => document.dlm = None,
            Edit::Nothing => {}
        }
    }

    /// The change summary the second audit records for this edit, as the owned auditor writes it.
    ///
    /// An unchanged tree already reads as "2 added": the binary snapshot has no `@DLM` section,
    /// so the section and its module look new. Dropping the section removes both, which is
    /// why that edit reads as no change.
    fn summary(self) -> &'static str {
        match self {
            Edit::Nothing => "diff=2 added",
            Edit::PopData | Edit::PopConfig | Edit::PopSecurity => "diff=2 added, 1 modified",
            Edit::DropEnums | Edit::DropSecurity => "diff=2 added, 1 deleted",
            Edit::DropDlm => "diff=No changes detected",
        }
    }
}

/// Standard base64 with padding: the utility the auditor uses is private to the crate.
fn base64(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for chunk in bytes.chunks(3) {
        let n = (chunk[0] as u32) << 16 | (*chunk.get(1).unwrap_or(&0) as u32) << 8 | *chunk.get(2).unwrap_or(&0) as u32;
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(ALPHABET[((n >> (18 - 6 * i)) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

/// Appends a comment line holding `snapshot` in the form the Enhanced auditor's snapshot
/// pattern (`ast_snapshot -> "..."`) matches.
///
/// The auditor writes the snapshot as `ast_snapshot="..."` inside the quoted `changes_summary`,
/// with an equals sign, which that pattern does not match, so an audit file written by the
/// auditor never gives the next
/// compilation a previous tree to compare with, and the comparison is never reached from a real
/// audit file. This test reaches it by supplying the snapshot in the form the pattern reads.
fn append_previous_snapshot(audit: &Path, snapshot: &[u8]) {
    let mut permissions = std::fs::metadata(audit).unwrap().permissions();
    #[allow(clippy::permissions_set_readonly_false)]
    permissions.set_readonly(false);
    std::fs::set_permissions(audit, permissions).unwrap();
    let mut text = std::fs::read_to_string(audit).unwrap();
    text.push_str(&format!("\n// ast_snapshot -> \"{}\"\n", base64(snapshot)));
    std::fs::write(audit, text).unwrap();
}

/// Audits `trees` and then the same trees after `edit`, through the owned or the document
/// auditor, and returns the audit file the second compilation left.
fn audit_twice(scratch: &Scratch, name: &str, source: &str, trees: &Trees, document: bool, edit: Edit) -> String {
    scratch.reset();
    let source_path = scratch.0.join(format!("{name}.mdix"));
    std::fs::write(&source_path, source).unwrap();
    let (source_arg, dir_arg) = (source_path.to_string_lossy().into_owned(), scratch.0.to_string_lossy().into_owned());

    let first_binary = BinaryPacker::new().pack_document(&trees.document).binary_data;
    let mut edited_owned = trees.owned.clone();
    let mut edited_document = trees.document.clone();
    edit.owned(&mut edited_owned);
    edit.document(&mut edited_document);

    let audit_path = scratch.0.join(format!("{name}.mdix.au"));
    for (round, binary) in [(0, first_binary.clone()), (1, first_binary.clone())] {
        if round == 1 {
            append_previous_snapshot(&audit_path, &first_binary);
        }
        if document {
            let tree = if round == 0 { trees.document.clone() } else { edited_document.clone() };
            let mut auditor = EnhancedAuditor::new_document(source_arg.clone(), dir_arg.clone(), tree.clone());
            auditor.start_audit_document(&tree, &binary).expect("the audit starts");
            auditor.finalize_audit().expect("the audit finishes");
        } else {
            let tree = if round == 0 { trees.owned.clone() } else { edited_owned.clone() };
            let mut auditor = EnhancedAuditor::new(source_arg.clone(), dir_arg.clone(), tree.clone());
            auditor.start_audit(&tree, &binary).expect("the audit starts");
            auditor.finalize_audit().expect("the audit finishes");
        }
    }
    normalise(&String::from_utf8_lossy(&std::fs::read(&audit_path).expect("an audit file")))
}

#[test]
fn the_enhanced_auditor_diffs_a_document_the_way_it_diffs_an_owned_tree() {
    let scratch = Scratch::new("auditor");
    // `security_01` has config, data, enums, a security section and a DLM section, so every
    // comparison the auditor makes has something to compare.
    let (source, mut trees) = compile("security_01_keyfile_aes256");
    with_default_security(&mut trees.document);
    trees.owned = trees.document.export();
    assert!(trees.owned.config.is_some() && trees.owned.data.is_some() && trees.owned.enums.is_some());
    assert!(trees.owned.security.is_some() && trees.owned.dlm.is_some());

    for edit in [Edit::Nothing, Edit::PopData, Edit::PopConfig, Edit::PopSecurity, Edit::DropEnums, Edit::DropSecurity, Edit::DropDlm] {
        let owned = audit_twice(&scratch, "audited", &source, &trees, false, edit);
        let document = audit_twice(&scratch, "audited", &source, &trees, true, edit);
        assert_eq!(
            diffs(&owned),
            ["diff=Initial compilation", edit.summary()],
            "{edit:?}: what the owned audit recorded"
        );
        assert!(owned == document, "{edit:?}: the audit files differ at {}", first_difference(&owned, &document));
    }
}

// ---------------------------------------------------------------------------------------------
// The trait's default method
// ---------------------------------------------------------------------------------------------

/// An auditor that reads the tree it is given, as a third-party implementation could.
#[derive(Default)]
struct RecordingAuditor {
    seen: Option<String>,
}

impl IAuditor for RecordingAuditor {
    fn module_name(&self) -> &str { "recording" }
    fn initialize(&mut self, _config: HashMap<String, String>) {}
    fn start_audit(&mut self, ast: &DixScript, _binary_data: &[u8]) -> AuditorResult<AuditResult> {
        self.seen = Some(format!("{ast:?}"));
        Ok(AuditResult::success(String::new(), String::new()))
    }
    fn log_step(&mut self, _: &str, _: &str, _: usize, _: usize, _: f64) {}
    fn log_decryption_attempt(&mut self, _: bool, _: &str, _: usize, _: usize, _: f64) {}
    fn finalize_audit(&mut self) -> AuditorResult<()> { Ok(()) }
    fn validate(&self) -> Result<(), String> { Ok(()) }
    fn get_metadata(&self) -> HashMap<String, String> { HashMap::new() }
    fn priority(&self) -> i32 { 0 }
}

#[test]
fn the_default_start_audit_document_hands_an_auditor_the_exported_tree() {
    let (_, trees) = compile("security_01_keyfile_aes256");
    let mut auditor = RecordingAuditor::default();
    auditor.start_audit_document(&trees.document, &[]).expect("the audit starts");
    let seen = auditor.seen.expect("the auditor was called");
    assert_eq!(seen, format!("{:?}", trees.owned));
    assert!(seen.len() > 500, "the exported tree is suspiciously small: {seen}");
}

// ---------------------------------------------------------------------------------------------
// The loader
// ---------------------------------------------------------------------------------------------

/// A value as text with the keys of every object in order: an object is a hash map, so its
/// `Debug` text lists the keys in an order that differs from one instance to the next.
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

fn sorted(data: &DixData) -> Vec<(String, String)> {
    let mut entries: Vec<(String, String)> =
        data.to_hashmap().into_iter().map(|(key, value)| (key, canonical(&value))).collect();
    entries.sort();
    entries
}

/// `compile_with_dlm_from_str` for a source with a compressor or an encryptor executes the
/// pipeline on the compiled document. The flow it replaced exported the document and ran the
/// owned executor on the export; rebuilt here from the owned entry points, it is the oracle.
/// Both results are decrypted with their own key and have to give the same data, which has
/// to be the data of the plain compile.
#[test]
fn compile_with_dlm_from_str_with_modules_matches_the_owned_flow_and_decrypts() {
    let loader = DixLoader::new_silent();
    let mut round_trips = 0;
    for name in ["01_gzip", "11_enum_only_gzip", "12_enum_only_aes256", "13_enum_only_gzip_aes256", "security_01_keyfile_aes256", "security_03_keyfile_gzip_aes256"] {
        let source = std::fs::read_to_string(corpus_path(name)).unwrap();
        let label = corpus_path(name).to_string_lossy().into_owned();

        // The old flow: export, default security section on a copy, pack, owned executor.
        let mut ast = loader.compile_to_resolved_ast_from_str(&source, &label).expect("compiles");
        ast.security = Some(SecurityUtilities::ensure_valid_security_section(ast.security.take(), ast.dlm.as_ref()));
        let binary = BinaryPacker::new().pack(&ast);
        assert!(binary.is_success, "{name}: {:?}", binary.errors);
        let expected = DLMPipelineExecutor::new(&label, "in-memory", DebugMode::Off).execute(&mut ast, binary.binary_data);
        assert!(expected.is_success, "{name}: {:?}", expected.errors);

        let actual = loader.compile_with_dlm_from_str(&source, &label).expect("compiles with DLM");
        assert!(actual.is_success, "{name}: {:?}", actual.errors);
        assert_eq!(expected.executed_modules, actual.executed_modules, "{name}: modules");
        // Two separate compiles stamp different times and draw different random values into the
        // data, so the sizes of what gzip makes of them are not equal; the decrypted data below
        // is the comparison that counts.
        assert_eq!(expected.original_size.abs_diff(actual.original_size) < 64, true, "{name}: original size");
        assert_eq!(expected.errors, actual.errors, "{name}: errors");

        let key = |result: &dixscript::Compiler::DLM::DLMPipelineResult| result.key_file_content.clone().unwrap_or_default();
        let old_data = loader
            .decompile_with_dlm_from_bytes(expected.processed_data.clone(), &key(&expected), &label)
            .unwrap_or_else(|e| panic!("{name}: the old flow's output does not decrypt: {e}"));
        let new_data = loader
            .decompile_with_dlm_from_bytes(actual.processed_data.clone(), &key(&actual), &label)
            .unwrap_or_else(|e| panic!("{name}: the new flow's output does not decrypt: {e}"));
        assert!(!sorted(&new_data).is_empty(), "{name}: nothing was decrypted");
        assert_eq!(sorted(&old_data), sorted(&new_data), "{name}: decrypted data");
        round_trips += 1;
    }
    assert_eq!(round_trips, 6);
}

/// `load_text` on a file with DLM modules packs and executes the compiled document, or audits
/// it when the only module is an auditor. The generated files are decrypted and compared with
/// the data `load_text` returned, and the audit file with the owned auditor's.
#[test]
fn load_text_with_modules_writes_files_that_decode_back_and_the_audit_the_owned_auditor_writes() {
    let loader = DixLoader::new_silent();
    let scratch = Scratch::new("load_text");

    let mut decoded = 0;
    for name in ["01_gzip", "12_enum_only_aes256", "13_enum_only_gzip_aes256", "security_03_keyfile_gzip_aes256"] {
        scratch.reset();
        let path = scratch.0.join(format!("{name}.mdix"));
        std::fs::copy(corpus_path(name), &path).unwrap();
        let mut options = DixLoadOptions::default();
        options.output_directory = Some(scratch.0.to_string_lossy().into_owned());

        let loaded = loader
            .load_text(&path.to_string_lossy(), &options)
            .unwrap_or_else(|e| panic!("{name}: load_text failed: {e}"));

        let enc = std::fs::read(scratch.0.join(format!("{name}.mdix.enc"))).unwrap_or_else(|e| panic!("{name}: no .enc file: {e}"));
        let key = std::fs::read_to_string(scratch.0.join(format!("{name}.mdix.key"))).unwrap_or_else(|e| panic!("{name}: no .key file: {e}"));
        let round_trip = loader
            .decompile_with_dlm_from_bytes(enc, &key, &name.to_string())
            .unwrap_or_else(|e| panic!("{name}: the generated files do not decode: {e}"));

        // `load_text` stamps the load time and the flags into `DixData`, not into its values.
        let (from_files, from_load) = (sorted(&round_trip), sorted(&loaded));
        assert!(!from_load.is_empty(), "{name}: load_text returned no values");
        let only_loaded: Vec<_> = from_load.iter().filter(|e| !from_files.contains(e)).collect();
        let only_decoded: Vec<_> = from_files.iter().filter(|e| !from_load.contains(e)).collect();
        assert!(only_loaded.is_empty() && only_decoded.is_empty(), "{name}: only in load_text {only_loaded:?}, only in the decoded files {only_decoded:?}");
        decoded += 1;
    }
    assert_eq!(decoded, 4);

    // An auditor-only file: `load_text` audits the compiled document with `new_document`.
    for name in ["07_diy_audit", "08_enhanced_audit"] {
        scratch.reset();
        let path = scratch.0.join(format!("{name}.mdix"));
        std::fs::copy(corpus_path(name), &path).unwrap();
        let mut options = DixLoadOptions::default();
        options.output_directory = Some(scratch.0.to_string_lossy().into_owned());
        loader
            .load_text(&path.to_string_lossy(), &options)
            .unwrap_or_else(|e| panic!("{name}: load_text failed: {e}"));
        let audit_path = scratch.0.join(format!("{name}.mdix.au"));
        let produced_text = normalise(&String::from_utf8_lossy(&std::fs::read(&audit_path).expect("an audit file")));
        let produced = without_snapshots(&produced_text);

        // The oracle: the owned auditor over the owned tree of the same file, in the same place.
        let source = std::fs::read_to_string(corpus_path(name)).unwrap();
        let tree = DixLoader::new_silent().compile_to_resolved_ast(&path.to_string_lossy()).expect("compiles");
        std::fs::remove_file(&audit_path).unwrap_or_else(|_| {
            let mut permissions = std::fs::metadata(&audit_path).unwrap().permissions();
            #[allow(clippy::permissions_set_readonly_false)]
            permissions.set_readonly(false);
            std::fs::set_permissions(&audit_path, permissions).unwrap();
            std::fs::remove_file(&audit_path).unwrap();
        });
        std::fs::write(&path, source).unwrap();
        let (source_arg, dir_arg) = (path.to_string_lossy().into_owned(), scratch.0.to_string_lossy().into_owned());
        if name == "08_enhanced_audit" {
            let mut auditor = EnhancedAuditor::new(source_arg, dir_arg, tree.clone());
            auditor.start_audit(&tree, &[]).expect("the audit starts");
            auditor.finalize_audit().expect("the audit finishes");
        } else {
            let mut auditor = dixscript::Compiler::DLM::Auditor::DiyAuditor::new(&source_arg, &dir_arg);
            auditor.start_audit(&tree, &[]).expect("the audit starts");
            auditor.finalize_audit().expect("the audit finishes");
        }
        let expected_text = normalise(&String::from_utf8_lossy(&std::fs::read(&audit_path).expect("an audit file")));
        let expected = without_snapshots(&expected_text);
        // Only the Enhanced auditor snapshots the tree; its snapshot has to hold the same data,
        // enums and security as the one the owned auditor wrote.
        assert_eq!(expected.contains("<snapshot>"), name == "08_enhanced_audit", "{name}: snapshot in the audit file");
        if name == "08_enhanced_audit" {
            let (old_tree, new_tree) = (snapshot_tree(&expected_text), snapshot_tree(&produced_text));
            assert!(old_tree.len() > 200, "the snapshot is suspiciously small: {old_tree}");
            assert!(old_tree == new_tree, "{name}: the snapshots differ at {}", first_difference(&old_tree, &new_tree));
        }
        assert!(expected == produced, "{name}: the audit file differs at {}", first_difference(&expected, &produced));
    }
}
