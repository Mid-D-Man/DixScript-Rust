// ============================================================================
// NOTICE: Full documentation, design decisions, and fix history for this file
// live in docs/dixscript/compiler.md, section "tests/converter_document.rs"
// ============================================================================
//! The converters read the arena `Document`, and the owned converters are their oracle.
//!
//! `DixConverter::to_hashmap`, `to_json`, `to_json_flat`, `to_toml` and `to_mdix` still take
//! the owned tree and still run the original code; the `*_document` methods read the arena
//! `@DATA` section in place. Over the same tree the two have to agree on everything an outside
//! reader sees: the flattened map, and the text and the error of every output. The tests
//! compare them over every corpus file that compiles, over hand-built trees that reach each
//! value type and each entry kind, and over a matrix of `to_mdix` options.
//!
//! Run with: `cargo test --test converter_document`

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use dixscript::Compiler::AST::arena::Document;
use dixscript::Compiler::AST::{
    ConfigEntry, ConfigSection, ConfigValue, DataEntry, DataSection, DixScript, EnumDeclaration,
    EnumField, EnumsSection, ObjectProperty, Position, PropertyAssignment, TablePath, Value,
};
use dixscript::Runtime::{DixConverter, DixFormatOptions, DixLoader, DixValue};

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

fn sorted(map: std::collections::HashMap<String, DixValue>) -> BTreeMap<String, String> {
    map.into_iter().map(|(key, value)| (key, canonical(&value))).collect()
}

/// The options `to_mdix` is run with, by name. `None` is the converter's own default.
fn mdix_options() -> Vec<(&'static str, Option<DixFormatOptions>)> {
    let with = |change: &dyn Fn(&mut DixFormatOptions)| {
        let mut options = DixFormatOptions::default();
        change(&mut options);
        Some(options)
    };
    vec![
        ("default", None),
        ("explicit default", Some(DixFormatOptions::default())),
        ("minify", with(&|o| o.minify = true)),
        ("compact", with(&|o| o.indented = false)),
        ("no config", with(&|o| o.include_config_section = false)),
        ("tabs", with(&|o| o.use_tabs = true)),
        ("indent 4", with(&|o| o.indent_size = 4)),
        ("inline enums", with(&|o| o.inline_enum_values = true)),
        ("inline enums, minify", with(&|o| { o.inline_enum_values = true; o.minify = true; })),
    ]
}

/// What the owned and the document converters disagree on for `document`, one line each. An
/// empty list means they agree on every output. `outputs` counts the comparisons made.
fn disagreements(label: &str, document: &Document, outputs: &mut usize) -> Vec<String> {
    let ast = document.export();
    let converter = DixConverter::new();
    let mut bad = Vec::new();
    let mut note = |what: String, same: bool| {
        *outputs += 1;
        if !same {
            bad.push(format!("{label}: {what}"));
        }
    };

    note("to_hashmap".into(), sorted(converter.to_hashmap(&ast)) == sorted(converter.to_hashmap_document(document)));
    for pretty in [false, true] {
        note(format!("to_json(pretty={pretty})"), converter.to_json(&ast, pretty) == converter.to_json_document(document, pretty));
        note(
            format!("to_json_flat(pretty={pretty})"),
            converter.to_json_flat(&ast, pretty) == converter.to_json_flat_document(document, pretty),
        );
    }
    #[cfg(feature = "toml-support")]
    note("to_toml".into(), converter.to_toml(&ast) == converter.to_toml_document(document));
    for (name, options) in mdix_options() {
        note(
            format!("to_mdix({name})"),
            converter.to_mdix(&ast, options.as_ref()) == converter.to_mdix_document(document, options.as_ref()),
        );
    }
    bad
}

fn assert_agree(label: &str, document: &Document) {
    let mut outputs = 0;
    let bad = disagreements(label, document, &mut outputs);
    assert!(bad.is_empty(), "the converters disagree:\n{}", bad.join("\n"));
    assert!(outputs >= 10, "{label}: only {outputs} outputs were compared");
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

/// The corpus files that compile, as documents. The `*_cloud_*` files go to the network and
/// wait for a timeout, so they are left out.
fn corpus_documents() -> Vec<(String, Document)> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../mdix_files");
    let mut files = Vec::new();
    collect_mdix(&root, &mut files);
    let loader = DixLoader::new_silent();
    files
        .into_iter()
        .filter(|path| !path.to_string_lossy().contains("_cloud_"))
        .filter_map(|path| {
            let label = path.strip_prefix(&root).unwrap().to_string_lossy().into_owned();
            loader.compile_to_document(&path.to_string_lossy()).ok().map(|d| (label, d))
        })
        .collect()
}

#[test]
fn the_document_converters_agree_with_the_owned_converters_over_the_corpus() {
    let documents = corpus_documents();
    assert!(documents.len() >= 60, "only {} corpus files compiled", documents.len());

    let (mut with_data, mut with_enums, mut with_config, mut outputs) = (0, 0, 0, 0);
    let mut bad = Vec::new();
    for (label, document) in &documents {
        with_data += document.data.is_some() as usize;
        with_enums += document.enums.is_some() as usize;
        with_config += document.config.is_some() as usize;
        bad.extend(disagreements(label, document, &mut outputs));
    }
    assert!(bad.is_empty(), "the converters disagree:\n{}", bad.join("\n"));
    assert!(with_data >= 55, "only {with_data} corpus files have a data section");
    assert!(with_enums >= 5, "only {with_enums} corpus files have an enums section");
    assert!(with_config >= 55, "only {with_config} corpus files have a config section");
    assert!(outputs >= documents.len() * 10, "only {outputs} outputs were compared");
}

// ---------------------------------------------------------------------------------------------
// Hand-built trees
// ---------------------------------------------------------------------------------------------

fn int(n: i32) -> Value {
    Value::Integer { value: n, position: P }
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

fn declaration(name: &str, fields: &[(&str, Option<i32>)]) -> EnumDeclaration {
    EnumDeclaration {
        name: name.to_string(),
        fields: fields
            .iter()
            .map(|(field, value)| EnumField { name: field.to_string(), value: *value, position: P })
            .collect(),
        position: P,
    }
}

fn config() -> ConfigSection {
    let entry = |key: &str, value: ConfigValue| ConfigEntry { key: key.to_string(), value, position: P };
    ConfigSection::new(
        vec![
            entry("name", ConfigValue::String("demo".to_string())),
            entry("retries", ConfigValue::Integer(3)),
            entry("ratio", ConfigValue::Float(0.5)),
            entry("enabled", ConfigValue::Boolean(true)),
            entry("created", ConfigValue::Date("2024-02-29".to_string())),
        ],
        P,
    )
}

fn tree(entries: Vec<DataEntry>) -> DixScript {
    let mut ast = DixScript::new();
    ast.config = Some(config());
    ast.data = Some(DataSection::new(entries, P));
    ast.enums = Some(EnumsSection::new(
        vec![declaration("Color", &[("Red", None), ("Green", Some(10)), ("Blue", None)])],
        P,
    ));
    ast
}

#[test]
fn the_converters_agree_for_every_value_type() {
    let ast = tree(vec![
        simple("integer", int(-7)),
        simple("long", Value::Long { value: 1 << 40, position: P }),
        simple("float", Value::Float { value: 1.5, position: P }),
        simple("double", Value::Double { value: -2.25, position: P }),
        simple("whole_double", Value::Double { value: 3.0, position: P }),
        simple("scientific", Value::ScientificNotation { value: 1.5e10, position: P }),
        simple("text", string("héllo \"quoted\"")),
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
        simple("regex", prefixed("r", vec![string("^a+$")])),
        simple("unknown_prefix", prefixed("x", vec![int(1), string("y")])),
        simple("enum_default", enum_value("Color", "Red")),
        simple("enum_explicit", enum_value("Color", "Green")),
        simple("enum_unknown_enum", enum_value("Shape", "Circle")),
        simple("enum_unknown_field", enum_value("Color", "Mauve")),
        simple("enum_in_array", array(vec![enum_value("Color", "Green")])),
        // Values that do not convert, or that to_mdix writes as nothing.
        simple("identifier", identifier("total")),
        simple("array_with_identifier", array(vec![int(1), identifier("x"), int(2)])),
        simple("object_with_identifier", object(vec![("keep", int(1)), ("drop", identifier("x"))])),
        simple("server.host", string("localhost")),
        simple("server.port", int(8080)),
    ]);
    assert_agree("every value type", &Document::from_owned(&ast));
}

#[test]
fn the_converters_agree_for_every_entry_kind() {
    let ast = tree(vec![
        table(&["server"], vec![("host", string("a")), ("port", int(80)), ("tags", array(vec![string("x")]))]),
        // The same path again: the objects merge.
        table(&["server"], vec![("host", string("b")), ("tls", Value::Boolean { value: true, position: P })]),
        table(&["server", "limits"], vec![("max", int(10)), ("nested", object(vec![("deep", int(1))]))]),
        table(&["empty"], vec![("only", identifier("x"))]),
        table(&["none"], vec![]),
        table(&["colours"], vec![("main", enum_value("Color", "Blue")), ("set", array(vec![enum_value("Color", "Red")]))]),
        group(&["rows"], vec![int(1), object(vec![("k", string("v"))]), identifier("dropped"), array(vec![int(2)])]),
        group(&["no_rows"], vec![]),
        group(&["a", "b"], vec![int(1)]),
        // A group array at a path and a deeper one: the nested JSON form cannot hold both.
        group(&["crates", "core"], vec![int(1)]),
        group(&["crates", "core", "src"], vec![int(2)]),
        object_property("settings", object(vec![("volume", int(11)), ("inner", object(vec![("deep", Value::Null { position: P })])), ("bad", identifier("x"))])),
        object_property("empty_settings", object(vec![])),
        object_property("not_an_object", int(1)),
        object_property("not_an_object_either", array(vec![int(1)])),
        simple("shared", int(1)),
        simple("shared.child", int(2)),
        simple("list[0]", int(3)),
    ]);
    assert_agree("every entry kind", &Document::from_owned(&ast));
}

#[test]
fn imported_enums_are_renamed_the_same_way_in_both_outputs() {
    let mut ast = tree(vec![
        simple("a", enum_value("Types.Priority", "High")),
        simple("b", enum_value("Types_Priority", "Low")),
        simple("c", enum_value("Other.Kind.Deep", "X")),
        table(&["t"], vec![("p", enum_value("Types.Priority", "High"))]),
    ]);
    // Two imported names that flatten to a local name that is taken, and one that is free.
    ast.enums = Some(EnumsSection::new(
        vec![
            declaration("Types_Priority", &[("Low", Some(1))]),
            declaration("Types.Priority", &[("High", Some(2))]),
            declaration("Other.Kind.Deep", &[("X", None)]),
            declaration("Color", &[("Red", None)]),
        ],
        P,
    ));
    let document = Document::from_owned(&ast);
    assert_agree("imported enums", &document);

    let text = DixConverter::new().to_mdix_document(&document, None).unwrap();
    assert!(text.contains("Types_Priority_2.High"), "the renamed enum is not in the output:\n{text}");
    assert!(text.contains("Other_Kind_Deep.X"), "the renamed enum is not in the output:\n{text}");
}

#[test]
fn the_converters_agree_without_data_enums_or_config() {
    let mut without_data = tree(vec![simple("a", int(1))]);
    without_data.data = None;
    assert_agree("no data", &Document::from_owned(&without_data));

    let mut without_enums = tree(vec![simple("a", enum_value("Color", "Red"))]);
    without_enums.enums = None;
    assert_agree("an enum value without an enums section", &Document::from_owned(&without_enums));

    let mut without_config = tree(vec![simple("a", int(1))]);
    without_config.config = None;
    assert_agree("no config", &Document::from_owned(&without_config));

    assert_agree("nothing at all", &Document::from_owned(&DixScript::new()));
}

#[test]
fn the_document_converters_do_not_change_the_document() {
    let ast = tree(vec![
        simple("a", enum_value("Color", "Green")),
        table(&["t"], vec![("x", int(1))]),
        group(&["g"], vec![int(1), int(2)]),
    ]);
    let document = Document::from_owned(&ast);
    let before = format!("{:?}", document.export());

    let converter = DixConverter::new();
    let _ = converter.to_hashmap_document(&document);
    let _ = converter.to_json_document(&document, true);
    let _ = converter.to_json_flat_document(&document, false);
    #[cfg(feature = "toml-support")]
    let _ = converter.to_toml_document(&document);
    for (_, options) in mdix_options() {
        let _ = converter.to_mdix_document(&document, options.as_ref());
    }

    assert_eq!(format!("{:?}", document.export()), before);
}
