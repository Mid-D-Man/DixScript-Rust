// ============================================================================
// NOTICE: Full documentation, design decisions, and fix history for this file
// live in docs/dixscript/compiler.md, section "tests/dix_data_document.rs"
// ============================================================================
//! `DixData::from_document` reads an arena `Document`, and `DixData::from_ast` is its oracle.
//!
//! `from_ast` still takes an owned `DixScript` and runs the original code. For the same compiled
//! tree the two have to give the same runtime view: the flattened values (and with them every
//! aggregate), the prefix index, the entry count and the config, enums, security and DLM
//! sections. The tests compare them over every corpus file that compiles, over hand-built trees
//! that reach each value type, each entry kind and each case where a value does not convert, and
//! over the loader paths that now build their `DixData` from the document.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

use chrono::{TimeZone, Utc};
use dixscript::Compiler::AST::arena::Document;
use dixscript::Compiler::AST::{
    DataEntry, DataSection, DixScript, EnumDeclaration, EnumField, EnumsSection, ObjectProperty,
    Position, PropertyAssignment, SecurityEntry, SecurityField, SecuritySection, TablePath, Value,
};
use dixscript::Runtime::{DixData, DixLoadOptions, DixLoader, DixValue};

const P: Position = Position::UNKNOWN;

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

/// Every place a path can be split into a parent and a child: the keys the prefix index is
/// asked about.
fn prefixes(key: &str) -> Vec<String> {
    let mut out = vec![key.to_string()];
    for (i, c) in key.char_indices() {
        if c == '.' || c == '[' {
            out.push(key[..i].to_string());
        }
    }
    out
}

/// What a `DixData` shows an outside reader, as text. `with_config` leaves out `@CONFIG`, which a
/// compile stamps with its own time.
fn view(data: &DixData, with_config: bool) -> String {
    let mut out = String::new();
    let flat = data.to_hashmap();
    let mut keys: Vec<&String> = flat.keys().collect();
    keys.sort();
    for key in &keys {
        out.push_str(&format!("{key} = {}\n", canonical(&flat[*key])));
    }
    let structural = data.to_structural_hashmap();
    let mut skeys: Vec<&String> = structural.keys().collect();
    skeys.sort();
    for key in skeys {
        out.push_str(&format!("structural {key} = {}\n", canonical(&structural[key])));
    }
    out.push_str(&format!("entry_count {}\n", data.entry_count()));

    let mut asked: BTreeSet<String> = BTreeSet::new();
    asked.insert(String::new());
    for key in &keys {
        asked.extend(prefixes(key));
    }
    for path in asked {
        let mut children = data.get_keys(&path);
        children.sort();
        out.push_str(&format!("children of {path:?}: {children:?}\n"));
    }

    if with_config {
        let mut config: Vec<_> = data.config.iter().flatten().collect();
        config.sort();
        out.push_str(&format!("config {config:?}\n"));
    }
    let mut enums: Vec<String> = data
        .enums
        .iter()
        .flatten()
        .map(|(name, fields)| {
            let mut fields: Vec<_> = fields.iter().collect();
            fields.sort();
            format!("{name}: {fields:?}")
        })
        .collect();
    enums.sort();
    out.push_str(&format!("enums {enums:?}\n"));
    let mut security: Vec<String> =
        data.security.iter().flatten().map(|(block, value)| format!("{block}: {}", canonical(value))).collect();
    security.sort();
    out.push_str(&format!("security {security:?} (present: {})\n", data.security.is_some()));
    out.push_str(&format!("dlm {:?}\n", data.dlm));
    out.push_str(&format!("{} {} {} {:?}\n", data.version, data.is_encrypted, data.is_compressed, data.applied_modules));
    out
}

fn first_difference(a: &str, b: &str) -> String {
    for (i, (x, y)) in a.lines().zip(b.lines()).enumerate() {
        if x != y {
            let cut = |line: &str| line.chars().take(220).collect::<String>();
            return format!("line {}:\n  from_ast:      {}\n  from_document: {}", i + 1, cut(x), cut(y));
        }
    }
    format!("one is a prefix of the other ({} and {} lines)", a.lines().count(), b.lines().count())
}

/// The two constructors over the same document, with the same arguments.
fn both(document: &Document) -> (DixData, DixData) {
    let when = Utc.with_ymd_and_hms(2026, 1, 2, 3, 4, 5).unwrap();
    let args = || ("1.0.0".to_string(), when, true, false, vec!["DEncryptor".to_string()]);
    let (v, t, e, c, m) = args();
    let owned = DixData::from_ast(document.export(), v, t, e, c, m);
    let (v, t, e, c, m) = args();
    (owned, DixData::from_document(document, v, t, e, c, m))
}

fn assert_agree(label: &str, document: &Document) {
    let (owned, from_document) = both(document);
    let (a, b) = (view(&owned, true), view(&from_document, true));
    assert!(a == b, "{label}: the views differ at {}", first_difference(&a, &b));
}

// ---------------------------------------------------------------------------------------------
// The corpus
// ---------------------------------------------------------------------------------------------

fn collect_mdix(dir: &Path, out: &mut Vec<PathBuf>) {
    let mut entries: Vec<PathBuf> = std::fs::read_dir(dir)
        .unwrap_or_else(|e| panic!("cannot read {}: {e}", dir.display()))
        .map(|entry| entry.unwrap().path())
        .collect();
    entries.sort();
    for path in entries {
        if path.is_dir() {
            collect_mdix(&path, out);
        } else if path.extension().map_or(false, |ext| ext == "mdix") {
            out.push(path);
        }
    }
}

/// The corpus files, without the `*_cloud_*` ones, which go to the network and wait for a timeout.
fn corpus_files() -> (PathBuf, Vec<PathBuf>) {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../mdix_files");
    let mut files = Vec::new();
    collect_mdix(&root, &mut files);
    files.retain(|path| !path.to_string_lossy().contains("_cloud_"));
    (root, files)
}

#[test]
fn from_document_agrees_with_from_ast_over_the_corpus() {
    let (root, files) = corpus_files();
    let loader = DixLoader::new_silent();
    let (mut compared, mut with_data, mut with_security, mut with_dlm, mut with_enums, mut with_config) = (0, 0, 0, 0, 0, 0);
    for path in files {
        let label = path.strip_prefix(&root).unwrap().to_string_lossy().into_owned();
        let Ok(document) = loader.compile_to_document(&path.to_string_lossy()) else { continue };
        assert_agree(&label, &document);
        compared += 1;
        with_data += usize::from(document.data.is_some());
        with_security += usize::from(document.security.is_some());
        with_dlm += usize::from(document.dlm.is_some());
        with_enums += usize::from(document.enums.is_some());
        with_config += usize::from(document.config.is_some());
    }
    // The corpus has to reach every section the view holds.
    assert!(compared >= 60, "only {compared} corpus files compiled");
    assert!(with_data >= 55 && with_config >= 55, "data {with_data}, config {with_config}");
    assert!(with_security >= 8, "only {with_security} files have a security section");
    assert!(with_dlm >= 10, "only {with_dlm} files have a DLM section");
    assert!(with_enums >= 5, "only {with_enums} files have enums");
}

// ---------------------------------------------------------------------------------------------
// Hand-built trees
// ---------------------------------------------------------------------------------------------

fn int(value: i32) -> Value {
    Value::Integer { value, position: P }
}

fn string(text: &str) -> Value {
    Value::String { value: text.to_string(), position: P }
}

fn array(values: Vec<Value>) -> Value {
    Value::Array { values, position: P }
}

fn identifier(name: &str) -> Value {
    Value::Identifier { value: name.to_string(), position: P }
}

fn prefixed(prefix: &str, arguments: Vec<Value>) -> Value {
    Value::PrefixedConstructor { prefix: prefix.to_string(), arguments, position: P }
}

fn object(pairs: Vec<(&str, Value)>) -> Value {
    Value::Object {
        properties: pairs
            .into_iter()
            .map(|(key, value)| ObjectProperty { key: key.to_string(), value, position: P })
            .collect(),
        position: P,
    }
}

fn enum_value(name: &str, field: &str) -> Value {
    Value::EnumValue { enum_name: name.to_string(), value: field.to_string(), position: P }
}

fn simple(name: &str, value: Value) -> DataEntry {
    DataEntry::SimpleProperty { name: name.to_string(), data_type: None, value, position: P }
}

fn table(path: &[&str], props: Vec<(&str, Value)>) -> DataEntry {
    DataEntry::TableProperty {
        path: TablePath::new(path.iter().map(|s| s.to_string()).collect()),
        properties: props
            .into_iter()
            .map(|(name, value)| PropertyAssignment { name: name.to_string(), data_type: None, value, position: P })
            .collect(),
        position: P,
    }
}

fn group(path: &[&str], items: Vec<Value>) -> DataEntry {
    DataEntry::GroupArray {
        path: TablePath::new(path.iter().map(|s| s.to_string()).collect()),
        items,
        position: P,
    }
}

fn object_property(name: &str, value: Value) -> DataEntry {
    DataEntry::ObjectProperty { name: name.to_string(), data_type: None, object: Box::new(value), position: P }
}

fn tree(entries: Vec<DataEntry>) -> DixScript {
    let mut ast = DixScript::new();
    ast.data = Some(DataSection::new(entries, P));
    ast.enums = Some(EnumsSection::new(
        vec![EnumDeclaration {
            name: "Color".to_string(),
            fields: vec![
                EnumField { name: "Red".to_string(), value: None, position: P },
                EnumField { name: "Green".to_string(), value: Some(10), position: P },
                EnumField { name: "Blue".to_string(), value: None, position: P },
            ],
            position: P,
        }],
        P,
    ));
    ast
}

#[test]
fn from_document_agrees_with_from_ast_for_every_value_type() {
    let ast = tree(vec![
        simple("integer", int(-7)),
        simple("long", Value::Long { value: 1 << 40, position: P }),
        simple("float", Value::Float { value: 1.5, position: P }),
        simple("double", Value::Double { value: -2.25, position: P }),
        simple("scientific", Value::ScientificNotation { value: 1.5e10, position: P }),
        simple("text", string("héllo")),
        simple("yes", Value::Boolean { value: true, position: P }),
        simple("nothing", Value::Null { position: P }),
        simple("hex", Value::HexColor { value: "#FF00AA".to_string(), position: P }),
        simple("day", Value::Date { value: "2024-02-29".to_string(), position: P }),
        simple("stamp", Value::Timestamp { value: "2024-02-29T10:20:30Z".to_string(), position: P }),
        simple("interpolated", Value::InterpolatedString { template: "a {b}".to_string(), expressions: vec![], position: P }),
        simple("list", array(vec![int(1), string("two"), array(vec![int(3)])])),
        simple("nested", Value::NestedArray { values: vec![int(1), int(2)], level: 2, position: P }),
        simple("obj", object(vec![("a", int(1)), ("b", object(vec![("c", string("d"))])), ("e", array(vec![int(5)]))])),
        simple("empty_array", array(vec![])),
        simple("empty_object", object(vec![])),
        simple("tuple", prefixed("t", vec![int(1), string("a"), identifier("skipped"), int(3)])),
        simple("blob", prefixed("b", vec![string("deadBEEF")])),
        simple("blob_without_a_string", prefixed("b", vec![int(1)])),
        simple("blob_without_arguments", prefixed("b", vec![])),
        simple("regex", prefixed("r", vec![string("^a+$")])),
        simple("regex_without_a_string", prefixed("r", vec![int(1)])),
        simple("unknown_prefix", prefixed("x", vec![int(1)])),
        simple("enum_default", enum_value("Color", "Red")),
        simple("enum_explicit", enum_value("Color", "Green")),
        simple("enum_after_explicit", enum_value("Color", "Blue")),
        simple("enum_unknown_enum", enum_value("Shape", "Circle")),
        simple("enum_unknown_field", enum_value("Color", "Mauve")),
        simple("enum_in_array", array(vec![enum_value("Color", "Green")])),
        // Values that do not convert: the property is left out, or the item is dropped.
        simple("identifier", identifier("total")),
        simple("array_with_identifier", array(vec![int(1), identifier("x"), int(2)])),
        simple("object_with_identifier", object(vec![("keep", int(1)), ("drop", identifier("x"))])),
        // A property written with a dot: the aggregate for the part before it is built afterwards.
        simple("server.host", string("localhost")),
        simple("server.port", int(8080)),
        simple("deep.er.leaf", int(1)),
    ]);
    assert_agree("every value type", &Document::from_owned(&ast));
}

#[test]
fn from_document_agrees_with_from_ast_for_every_entry_kind() {
    let ast = tree(vec![
        table(&["server"], vec![("host", string("a")), ("port", int(80)), ("tags", array(vec![string("x")]))]),
        // The same path again: the aggregates merge, and the first value of a key wins.
        table(&["server"], vec![("host", string("b")), ("tls", Value::Boolean { value: true, position: P })]),
        table(&["server", "limits"], vec![("max", int(10)), ("nested", object(vec![("deep", int(1))]))]),
        // Every property fails to convert: no aggregate is inserted.
        table(&["empty"], vec![("only", identifier("x"))]),
        table(&["none"], vec![]),
        group(&["rows"], vec![int(1), object(vec![("k", string("v"))]), identifier("dropped"), array(vec![int(2)])]),
        group(&["no_rows"], vec![]),
        group(&["a", "b"], vec![int(1)]),
        object_property("settings", object(vec![("volume", int(11)), ("inner", object(vec![("deep", Value::Null { position: P })])), ("bad", identifier("x"))])),
        object_property("empty_settings", object(vec![])),
        // Not an object: the entry is ignored.
        object_property("not_an_object", int(1)),
        object_property("not_an_object_either", array(vec![int(1)])),
        // A key that is also a prefix of another key.
        simple("shared", int(1)),
        simple("shared.child", int(2)),
        simple("list[0]", int(3)),
    ]);
    assert_agree("every entry kind", &Document::from_owned(&ast));
}

#[test]
fn from_document_agrees_with_from_ast_for_security_and_missing_sections() {
    let mut ast = tree(vec![simple("a", int(1))]);
    ast.security = Some(SecuritySection::new(
        vec![
            SecurityEntry {
                block_key: "encryption".to_string(),
                fields: vec![
                    SecurityField { key: "algorithm".to_string(), value: string("aes256-gcm"), position: P },
                    SecurityField { key: "key_length".to_string(), value: int(32), position: P },
                    SecurityField { key: "salt".to_string(), value: prefixed("b", vec![string("00ff")]), position: P },
                    // A field that does not convert is left out of its block.
                    SecurityField { key: "bad".to_string(), value: identifier("x"), position: P },
                    // Enum values in security resolve without the enums table, as in the owned view.
                    SecurityField { key: "mode".to_string(), value: enum_value("Color", "Green"), position: P },
                ],
                position: P,
            },
            SecurityEntry { block_key: "empty".to_string(), fields: vec![], position: P },
        ],
        P,
    ));
    assert_agree("security", &Document::from_owned(&ast));

    // The sections a tree can lack.
    let mut without_data = DixScript::new();
    without_data.enums = ast.enums.clone();
    assert_agree("no data", &Document::from_owned(&without_data));
    assert_agree("nothing at all", &Document::from_owned(&DixScript::new()));
    let mut no_enums = tree(vec![simple("c", enum_value("Color", "Green"))]);
    no_enums.enums = None;
    assert_agree("an enum value without an enums section", &Document::from_owned(&no_enums));
}

#[test]
fn the_views_are_not_vacuous() {
    // The comparison above is only worth something if the view shows the data.
    let ast = tree(vec![table(&["server"], vec![("host", string("a")), ("port", int(80))]), simple("enum", enum_value("Color", "Green"))]);
    let (owned, from_document) = both(&Document::from_owned(&ast));
    for data in [&owned, &from_document] {
        assert_eq!(data.get::<String>("server.host").unwrap(), "a");
        assert_eq!(data.get::<i32>("server.port").unwrap(), 80);
        assert_eq!(data.entry_count(), 4); // server, server.host, server.port, enum
        let mut keys = data.get_keys("server");
        keys.sort();
        assert_eq!(keys, ["host", "port"]);
        assert!(matches!(data.get_value("enum"), Some(DixValue::Enum { value: 10, .. })));
    }
    assert!(view(&owned, true).lines().count() > 10);
}

// ---------------------------------------------------------------------------------------------
// The loader
// ---------------------------------------------------------------------------------------------

/// `load_text` and `load_from_str` now build their `DixData` from the compiled document; the
/// flow they replaced exported it and called `from_ast`. A file is compared only if the old flow
/// agrees with itself across two compiles, because a few corpus files compile to different
/// values every time (a clock, a random number or a hash-ordered list).
#[test]
fn load_text_and_load_from_str_give_what_from_ast_of_the_export_gives() {
    let (root, files) = corpus_files();
    let loader = DixLoader::new_silent();
    let options = DixLoadOptions::default();
    let (mut text_compared, mut str_compared, mut skipped) = (0, 0, 0);

    for path in files {
        let label = path.strip_prefix(&root).unwrap().to_string_lossy().into_owned();
        let source = std::fs::read(&path).unwrap();
        // Files with DLM modules write files next to the source; they are covered below, from
        // copies in a scratch directory.
        if String::from_utf8_lossy(&source).contains("@DLM") {
            continue;
        }
        // The large sources are covered by the corpus test above; here each file is compiled
        // four times.
        if source.len() > 100_000 {
            continue;
        }
        let path = path.to_string_lossy().into_owned();
        let old_flow = |loader: &DixLoader| {
            loader.compile_to_resolved_ast(&path).map(|ast| {
                let when = Utc.with_ymd_and_hms(2026, 1, 2, 3, 4, 5).unwrap();
                view(&DixData::from_ast(ast, "1.0.0".to_string(), when, false, false, vec![]), false)
            })
        };

        let expected = old_flow(&loader);
        if expected != old_flow(&loader) {
            skipped += 1;
            continue;
        }
        match (&expected, loader.load_text(&path, &options)) {
            (Ok(expected), Ok(loaded)) => {
                let loaded = view(&loaded, false);
                assert!(expected == &loaded, "{label}: load_text differs at {}", first_difference(expected, &loaded));
                text_compared += 1;
            }
            (Err(_), Err(_)) => {}
            (expected, loaded) => panic!("{label}: the old flow gave {:?}, load_text gave {:?}", expected.as_ref().map(|_| "a value"), loaded.map(|_| "a value")),
        }

        // The string entry point has no path to resolve imports from, so files that need
        // them fail in both flows; the ones that compile have to agree.
        let text = String::from_utf8_lossy(&source).into_owned();
        let old_str = |loader: &DixLoader| {
            loader.compile_to_resolved_ast_from_str(&text, "<string_input>").map(|ast| {
                let when = Utc.with_ymd_and_hms(2026, 1, 2, 3, 4, 5).unwrap();
                view(&DixData::from_ast(ast, "1.0.0".to_string(), when, false, false, vec![]), false)
            })
        };
        let expected = old_str(&loader);
        if expected == old_str(&loader) {
            match (&expected, loader.load_from_str(&text, &options)) {
                (Ok(expected), Ok(loaded)) => {
                    let loaded = view(&loaded, false);
                    assert!(expected == &loaded, "{label}: load_from_str differs at {}", first_difference(expected, &loaded));
                    str_compared += 1;
                }
                (Err(_), Err(_)) => {}
                (expected, loaded) => panic!("{label}: the old flow gave {:?}, load_from_str gave {:?}", expected.as_ref().map(|_| "a value"), loaded.map(|_| "a value")),
            }
        }
    }
    assert!(text_compared >= 40, "only {text_compared} files were compared through load_text ({skipped} skipped)");
    assert!(str_compared >= 25, "only {str_compared} files were compared through load_from_str");
    assert!(skipped <= 12, "{skipped} files compile differently each time");
}

/// A scratch directory, emptied first and removed on drop. The files the DLM modules write are
/// locked read-only, so they are made writable before they are deleted.
struct Scratch(PathBuf);

impl Scratch {
    fn new(tag: &str) -> Scratch {
        static COUNTER: AtomicUsize = AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!(
            "dixscript_dix_data_document_{}_{}_{}",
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
}

impl Drop for Scratch {
    fn drop(&mut self) {
        Scratch::clear(&self.0);
    }
}

/// A file with a compressor, an encryptor or an auditor: `load_text` runs the DLM pipeline on a
/// copy of the document and returns the document it compiled, so the security section in the
/// returned `DixData` has to be the one the compile gave the tree, not the one the pipeline
/// completes for its own use.
#[test]
fn load_text_on_files_with_dlm_modules_keeps_the_security_section_the_compile_gave() {
    let loader = DixLoader::new_silent();
    let scratch = Scratch::new("dlm");
    let mut compared = 0;
    for name in [
        "01_gzip",
        "07_diy_audit",
        "08_enhanced_audit",
        "11_enum_only_gzip",
        "12_enum_only_aes256",
        "13_enum_only_gzip_aes256",
        "security_01_keyfile_aes256",
        "security_03_keyfile_gzip_aes256",
    ] {
        let from = Path::new(env!("CARGO_MANIFEST_DIR")).join("../mdix_files/tests/dlm").join(format!("{name}.mdix"));
        let path = scratch.0.join(format!("{name}.mdix"));
        std::fs::copy(&from, &path).unwrap();
        let mut options = DixLoadOptions::default();
        options.output_directory = Some(scratch.0.to_string_lossy().into_owned());

        let loaded = loader.load_text(&path.to_string_lossy(), &options).unwrap_or_else(|e| panic!("{name}: {e}"));
        let ast = loader.compile_to_resolved_ast(&path.to_string_lossy()).unwrap();
        let when = Utc.with_ymd_and_hms(2026, 1, 2, 3, 4, 5).unwrap();
        let old = DixData::from_ast(ast, "1.0.0".to_string(), when, false, false, vec![]);

        // The security section the compile gave: the same blocks and fields, whatever random
        // values a generated key put in them.
        let shape = |data: &DixData| -> Vec<String> {
            let mut blocks: Vec<String> = data
                .security
                .iter()
                .flatten()
                .map(|(block, value)| match value {
                    DixValue::Object(fields) => {
                        let mut keys: Vec<&String> = fields.keys().collect();
                        keys.sort();
                        format!("{block}: {keys:?}")
                    }
                    other => format!("{block}: {other:?}"),
                })
                .collect();
            blocks.sort();
            blocks
        };
        assert_eq!(old.security.is_some(), loaded.security.is_some(), "{name}: security present");
        assert_eq!(shape(&old), shape(&loaded), "{name}: security blocks");
        assert_eq!(old.dlm, loaded.dlm, "{name}: dlm");
        compared += 1;
    }
    assert_eq!(compared, 8);
}

/// `throw_on_missing_sections` is checked on the compiled document now, not on an exported tree:
/// a source without `@DATA` has to be refused by both entry points, and accepted without the
/// option.
#[test]
fn a_source_without_data_is_refused_only_when_the_option_asks_for_it() {
    let loader = DixLoader::new_silent();
    let scratch = Scratch::new("missing_data");
    let source = "@CONFIG(\n  version -> \"1.0.0\"\n)\n";
    let path = scratch.0.join("no_data.mdix");
    std::fs::write(&path, source).unwrap();

    let mut strict = DixLoadOptions::default();
    strict.throw_on_missing_sections = true;
    let lenient = DixLoadOptions::default();
    assert!(!lenient.throw_on_missing_sections, "the option is off by default");

    let from_file = loader.load_text(&path.to_string_lossy(), &strict).map(|_| ()).expect_err("load_text should refuse");
    assert!(from_file.contains("Expected @DATA section not found"), "{from_file}");
    let from_text = loader.load_from_str(source, &strict).map(|_| ()).expect_err("load_from_str should refuse");
    assert!(from_text.contains("Expected @DATA section not found"), "{from_text}");

    let data = loader.load_text(&path.to_string_lossy(), &lenient).expect("load_text without the option");
    assert_eq!(data.entry_count(), 0);
    assert_eq!(loader.load_from_str(source, &lenient).expect("load_from_str without the option").entry_count(), 0);
}
