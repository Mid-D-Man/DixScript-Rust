// ============================================================================
// NOTICE: Full documentation, design decisions, and fix history for this file
// live in docs/dixscript/compiler.md, section "Runtime/dix_value.rs"
// ============================================================================
use std::collections::HashMap;
use serde::Serialize;
use crate::Compiler::AST::arena::{Arena, ValueId, ValueNode};

/// Runtime value type for loaded DixScript data.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(untagged)]
pub enum DixValue {
    Null,
    Bool(bool),
    Int(i32), ///32-bit integer
    /// 64-bit integer. Produced by `L`-suffixed literals or auto-promotion.
    Long(i64),
    Float(f32),
    Double(f64),
    String(String),
    Date(String),
    Timestamp(String),
    HexColor(String),
    Blob(String),
    Regex(String),
    Array(Vec<DixValue>),
    Object(HashMap<String, DixValue>),
    Tuple(Vec<DixValue>),
    Enum { enum_name: String, field_name: String, value: i32 },
}

impl DixValue {
    #[inline] pub fn bool(value: bool)   -> Self { DixValue::Bool(value) }
    #[inline] pub fn int(value: i32)     -> Self { DixValue::Int(value) }
    #[inline] pub fn long(value: i64)    -> Self { DixValue::Long(value) }
    #[inline] pub fn float(value: f32)   -> Self { DixValue::Float(value) }
    #[inline] pub fn double(value: f64)  -> Self { DixValue::Double(value) }
    pub fn string(value: impl Into<String>) -> Self { DixValue::String(value.into()) }
    pub fn array(values: Vec<DixValue>)     -> Self { DixValue::Array(values) }
    pub fn object(properties: HashMap<String, DixValue>) -> Self { DixValue::Object(properties) }

    #[inline]
    pub fn is_null(&self) -> bool { matches!(self, DixValue::Null) }

    pub fn as_bool(&self) -> Option<bool> {
        match self { DixValue::Bool(b) => Some(*b), _ => None }
    }

    pub fn as_int(&self) -> Option<i32> {
        match self {
            DixValue::Int(i)    => Some(*i),
            DixValue::Long(l)   => Some(*l as i32),
            DixValue::Float(f)  => Some(*f as i32),
            DixValue::Double(d) => Some(*d as i32),
            // An enum IS its underlying int as far as ergonomic/dynamic-style
            // access is concerned (config["status"].as_int()) -- callers who
            // specifically need the name/field back use the Enum match arm
            // directly instead of this accessor.
            DixValue::Enum { value, .. } => Some(*value),
            _ => None,
        }
    }

    /// Returns the numeric value as i64, lossless for both Int and Long.
    pub fn as_long(&self) -> Option<i64> {
        match self {
            DixValue::Long(l)   => Some(*l),
            DixValue::Int(i)    => Some(*i as i64),
            DixValue::Float(f)  => Some(*f as i64),
            DixValue::Double(d) => Some(*d as i64),
            _ => None,
        }
    }

    pub fn as_float(&self) -> Option<f64> {
        match self {
            DixValue::Int(i)    => Some(*i as f64),
            DixValue::Long(l)   => Some(*l as f64),
            DixValue::Float(f)  => Some(*f as f64),
            DixValue::Double(d) => Some(*d),
            _ => None,
        }
    }

    pub fn as_string(&self) -> Option<&str> {
        match self {
            DixValue::String(s)    => Some(s.as_str()),
            DixValue::Date(s)      => Some(s.as_str()),
            DixValue::Timestamp(s) => Some(s.as_str()),
            DixValue::HexColor(s)  => Some(s.as_str()),
            DixValue::Blob(s)      => Some(s.as_str()),
            DixValue::Regex(s)     => Some(s.as_str()),
            _ => None,
        }
    }

    pub fn as_array(&self) -> Option<&[DixValue]> {
        match self { DixValue::Array(arr) => Some(arr.as_slice()), _ => None }
    }

    pub fn as_object(&self) -> Option<&HashMap<String, DixValue>> {
        match self { DixValue::Object(obj) => Some(obj), _ => None }
    }

    /// The `(enum_name, field_name, value)` triple, when this is an Enum.
    /// Prefer `as_int()` when you only care about the value.
    pub fn as_enum(&self) -> Option<(&str, &str, i32)> {
        match self {
            DixValue::Enum { enum_name, field_name, value } => {
                Some((enum_name.as_str(), field_name.as_str(), *value))
            }
            _ => None,
        }
    }

    pub fn type_name(&self) -> &'static str {
        match self {
            DixValue::Null         => "null",
            DixValue::Bool(_)      => "bool",
            DixValue::Int(_)       => "int",
            DixValue::Long(_)      => "long",
            DixValue::Float(_)     => "float",
            DixValue::Double(_)    => "double",
            DixValue::String(_)    => "string",
            DixValue::Date(_)      => "date",
            DixValue::Timestamp(_) => "timestamp",
            DixValue::HexColor(_)  => "hexcolor",
            DixValue::Blob(_)      => "blob",
            DixValue::Regex(_)     => "regex",
            DixValue::Array(_)     => "array",
            DixValue::Object(_)    => "object",
            DixValue::Tuple(_)     => "tuple",
            DixValue::Enum { .. }  => "enum",
        }
    }
}

// ── Dynamic-style access ─────────────────────────────────────────────────────
//
// `DixValue` is already the tagged-union "dynamic value" type for this
// codebase (see the `Enum`/`Object`/`Array` variants above) -- this is the
// chainable-access layer on top of it, the closest stable-Rust equivalent to
// C#'s `dynamic` member-chain feel: `config["timer"]["uop"].as_int()`.
//
// `std::ops::Index` must return a `&Self::Output` -- it can't return
// `Option<&DixValue>` or build a value on the fly, so a missing key/index
// can't just be `None` here the way `as_int()` etc. can be. Same trick
// `serde_json::Value` uses: index into a non-object/array, or index with a
// key/position that isn't there, and you get back a reference to a shared
// `Null` instead of a panic. Chains stay unwind-free through any number of
// missing links -- `config["nope"]["also_nope"][3].as_int()` is `None`, not
// a crash -- and the failure only becomes visible at the terminal `as_*()`
// call, exactly where a C# `dynamic` chain would throw at its first invalid
// member instead.
pub(crate) static DIX_NULL: DixValue = DixValue::Null;

impl std::ops::Index<&str> for DixValue {
    type Output = DixValue;
    fn index(&self, key: &str) -> &DixValue {
        match self {
            DixValue::Object(map) => map.get(key).unwrap_or(&DIX_NULL),
            _ => &DIX_NULL,
        }
    }
}

impl std::ops::Index<usize> for DixValue {
    type Output = DixValue;
    fn index(&self, i: usize) -> &DixValue {
        match self {
            DixValue::Array(items) | DixValue::Tuple(items) => items.get(i).unwrap_or(&DIX_NULL),
            _ => &DIX_NULL,
        }
    }
}

impl std::fmt::Display for DixValue {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            DixValue::Null                                   => write!(f, "null"),
            DixValue::Bool(b)                                => write!(f, "{}", b),
            DixValue::Int(i)                                 => write!(f, "{}", i),
            DixValue::Long(l)                                => write!(f, "{}L", l),
            DixValue::Float(fl)                              => write!(f, "{}f", fl),
            DixValue::Double(d)                              => write!(f, "{}", d),
            DixValue::String(s)                              => write!(f, "\"{}\"", s),
            DixValue::Date(d)                                => write!(f, "{}", d),
            DixValue::Timestamp(t)                           => write!(f, "{}", t),
            DixValue::HexColor(c)                            => write!(f, "{}", c),
            DixValue::Blob(b)                                => write!(f, "b:({})", b),
            DixValue::Regex(r)                               => write!(f, "r:({})", r),
            DixValue::Enum { enum_name, field_name, value } => {
                write!(f, "{}.{} = {}", enum_name, field_name, value)
            }
            DixValue::Array(arr) => {
                write!(f, "[")?;
                for (i, item) in arr.iter().enumerate() {
                    if i > 0 { write!(f, ", ")?; }
                    write!(f, "{}", item)?;
                }
                write!(f, "]")
            }
            DixValue::Object(obj) => {
                write!(f, "{{")?;
                for (i, (k, v)) in obj.iter().enumerate() {
                    if i > 0 { write!(f, ", ")?; }
                    write!(f, "{}: {}", k, v)?;
                }
                write!(f, "}}")
            }
            DixValue::Tuple(items) => {
                write!(f, "t:(")?;
                for (i, item) in items.iter().enumerate() {
                    if i > 0 { write!(f, ", ")?; }
                    write!(f, "{}", item)?;
                }
                write!(f, ")")
            }
        }
    }
}

// ── From impls ────────────────────────────────────────────────────────────────

impl From<bool>   for DixValue { fn from(v: bool)   -> Self { DixValue::Bool(v) } }
impl From<i32>    for DixValue { fn from(v: i32)     -> Self { DixValue::Int(v) } }
impl From<i64>    for DixValue { fn from(v: i64)     -> Self { DixValue::Long(v) } }
impl From<f32>    for DixValue { fn from(v: f32)     -> Self { DixValue::Float(v) } }
impl From<f64>    for DixValue { fn from(v: f64)     -> Self { DixValue::Double(v) } }
impl From<String> for DixValue { fn from(v: String)  -> Self { DixValue::String(v) } }
impl From<&str>   for DixValue { fn from(v: &str)    -> Self { DixValue::String(v.to_string()) } }
impl From<Vec<DixValue>>             for DixValue { fn from(v: Vec<DixValue>)             -> Self { DixValue::Array(v) } }
impl From<HashMap<String, DixValue>> for DixValue { fn from(v: HashMap<String, DixValue>) -> Self { DixValue::Object(v) } }

// NOTE: TryFrom<DixValue> for i64 lives in dix_data.rs — do NOT duplicate here.

// ── Shared AST -> DixValue conversion ───────────────────────────────────────
//
// Previously this exact match (all 18-ish `Value` variants) was implemented
// twice, nearly verbatim, in `dix_data.rs` (`DixData::ast_value_to_dix_value`)
// and `converter.rs` (`DixConverter::convert_ast_value_to_dix_value`). Two
// copies of the same logic in the same crate is exactly the kind of drift
// risk that produced the ScientificNotation/InterpolatedString/NestedArray
// gaps documented in converter.rs's history — a fix applied to one copy
// silently doesn't apply to the other. There is now exactly one
// implementation; both call sites delegate to it.

/// Convert a single AST `Value` node into a runtime `DixValue`.
///
/// `enums` resolves `Value::EnumValue { enum_name, value: field_name }`
/// references to their declared integer value; pass `None` when no enum
/// table is available (the field then resolves to `0`).
///
/// Runtime-only / unresolved AST nodes (`Lambda`, `Range`, `Identifier`,
/// `QuickFuncCall`, `Expression`, error/diagnostic variants) are not
/// representable as static data and return `None`.
pub(crate) fn ast_value_to_dix_value(
    value: &crate::Compiler::AST::Value,
    enums: Option<&HashMap<String, HashMap<String, i32>>>,
) -> Option<DixValue> {
    use crate::Compiler::AST::Value;

    match value {
        Value::Null { .. }                          => Some(DixValue::Null),
        Value::Boolean { value: b, .. }              => Some(DixValue::Bool(*b)),
        Value::Integer { value: i, .. }              => Some(DixValue::Int(*i)),
        Value::Long { value: l, .. }                 => Some(DixValue::Long(*l)),
        Value::Float { value: f, .. }                => Some(DixValue::Float(*f)),
        Value::Double { value: d, .. }                => Some(DixValue::Double(*d)),
        Value::ScientificNotation { value: d, .. }    => Some(DixValue::Double(*d)),
        Value::String { value: s, .. }                => Some(DixValue::String(s.clone())),
        Value::Date { value: d, .. }                  => Some(DixValue::Date(d.clone())),
        Value::Timestamp { value: t, .. }             => Some(DixValue::Timestamp(t.clone())),
        Value::HexColor { value: c, .. }              => Some(DixValue::HexColor(c.clone())),
        Value::InterpolatedString { template, .. }    => Some(DixValue::String(template.clone())),

        Value::Array { values, .. } | Value::NestedArray { values, .. } => {
            let items: Vec<DixValue> = values.iter()
                .filter_map(|v| ast_value_to_dix_value(v, enums))
                .collect();
            Some(DixValue::Array(items))
        }

        Value::Object { properties, .. } => {
            let mut obj = HashMap::new();
            for prop in properties {
                if let Some(dix_value) = ast_value_to_dix_value(&prop.value, enums) {
                    obj.insert(prop.key.clone(), dix_value);
                }
            }
            Some(DixValue::Object(obj))
        }

        Value::EnumValue { enum_name, value: field_name, .. } => {
            let resolved = enums
                .and_then(|e| e.get(enum_name.as_str()))
                .and_then(|fields| fields.get(field_name.as_str()))
                .copied()
                .unwrap_or(0);
            Some(DixValue::Enum {
                enum_name:  enum_name.clone(),
                field_name: field_name.clone(),
                value:      resolved,
            })
        }

        Value::PrefixedConstructor { prefix, arguments, .. } => match prefix.as_str() {
            "t" => {
                let items: Vec<DixValue> = arguments.iter()
                    .filter_map(|v| ast_value_to_dix_value(v, enums))
                    .collect();
                Some(DixValue::Tuple(items))
            }
            "b" => match arguments.first() {
                Some(Value::String { value: s, .. }) => Some(DixValue::Blob(s.clone())),
                _ => None,
            },
            "r" => match arguments.first() {
                Some(Value::String { value: s, .. }) => Some(DixValue::Regex(s.clone())),
                _ => None,
            },
            _ => None,
        },

        _ => None,
    }
            }

/// The arena counterpart of [`ast_value_to_dix_value`]: the same conversion for the value `id`
/// of an [`Arena`], without exporting it to an owned `Value` first.
///
/// Every case is the owned one: the same variants convert, the same ones (identifiers, calls,
/// expressions, ranges, lambdas and errors) give `None`, an unknown enum value resolves to 0, and
/// a prefixed constructor other than a tuple, a blob with a string argument or a regex with a
/// string argument gives `None`.
pub(crate) fn node_to_dix_value(
    arena: &Arena,
    id: ValueId,
    enums: Option<&HashMap<String, HashMap<String, i32>>>,
) -> Option<DixValue> {
    match arena.value(id) {
        ValueNode::Null { .. }                           => Some(DixValue::Null),
        ValueNode::Boolean { value, .. }                 => Some(DixValue::Bool(*value)),
        ValueNode::Integer { value, .. }                 => Some(DixValue::Int(*value)),
        ValueNode::Long { value, .. }                    => Some(DixValue::Long(*value)),
        ValueNode::Float { value, .. }                   => Some(DixValue::Float(*value)),
        ValueNode::Double { value, .. }                  => Some(DixValue::Double(*value)),
        ValueNode::ScientificNotation { value, .. }      => Some(DixValue::Double(*value)),
        ValueNode::String { value, .. }                  => Some(DixValue::String(arena.text(*value).to_string())),
        ValueNode::Date { value, .. }                    => Some(DixValue::Date(arena.text(*value).to_string())),
        ValueNode::Timestamp { value, .. }               => Some(DixValue::Timestamp(arena.text(*value).to_string())),
        ValueNode::HexColor { value, .. }                => Some(DixValue::HexColor(arena.text(*value).to_string())),
        ValueNode::InterpolatedString { template, .. }   => Some(DixValue::String(arena.text(*template).to_string())),

        ValueNode::Array { values, .. } | ValueNode::NestedArray { values, .. } => {
            let items: Vec<DixValue> = arena.value_list(*values).iter()
                .filter_map(|&v| node_to_dix_value(arena, v, enums))
                .collect();
            Some(DixValue::Array(items))
        }

        ValueNode::Object { properties, .. } => {
            let mut obj = HashMap::new();
            for prop in arena.prop_list(*properties) {
                if let Some(dix_value) = node_to_dix_value(arena, prop.value, enums) {
                    obj.insert(arena.text(prop.key).to_string(), dix_value);
                }
            }
            Some(DixValue::Object(obj))
        }

        ValueNode::EnumValue { enum_name, value: field_name, .. } => {
            let (enum_name, field_name) = (arena.text(*enum_name), arena.text(*field_name));
            let resolved = enums
                .and_then(|e| e.get(enum_name))
                .and_then(|fields| fields.get(field_name))
                .copied()
                .unwrap_or(0);
            Some(DixValue::Enum {
                enum_name:  enum_name.to_string(),
                field_name: field_name.to_string(),
                value:      resolved,
            })
        }

        ValueNode::PrefixedConstructor { prefix, arguments, .. } => {
            let arguments = arena.value_list(*arguments);
            let first_string = || match arguments.first().map(|&a| arena.value(a)) {
                Some(ValueNode::String { value, .. }) => Some(arena.text(*value).to_string()),
                _ => None,
            };
            match arena.text(*prefix) {
                "t" => {
                    let items: Vec<DixValue> = arguments.iter()
                        .filter_map(|&v| node_to_dix_value(arena, v, enums))
                        .collect();
                    Some(DixValue::Tuple(items))
                }
                "b" => first_string().map(DixValue::Blob),
                "r" => first_string().map(DixValue::Regex),
                _   => None,
            }
        }

        _ => None,
    }
}
