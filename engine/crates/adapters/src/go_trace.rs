//! Bounded Go trace source generation. Execution and evidence qualification are separate.
use hypertrial_contracts::Digest;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::{self, Write};
use std::path::Path;

const MAX_STEPS: usize = 200;
const MAX_ITEMS: usize = 4096;
const MAX_TEXT: usize = 65536;
const MAX_OUTPUT: usize = 262144;
const MAX_DEPTH: usize = 16;

/// A Go type from the restricted expression vocabulary.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    content = "value",
    rename_all = "snake_case",
    deny_unknown_fields
)]
pub enum GoType {
    /// A supported predeclared scalar type.
    Scalar(String),
    /// A type declared in the target package.
    Named(String),
    /// A pointer to a type.
    Pointer(Box<GoType>),
    /// A slice of a type.
    Slice(Box<GoType>),
    /// A map with a key and value type.
    Map(Box<GoType>, Box<GoType>),
}

/// Structured data or a reference to a previously saved value.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum GoValue {
    /// A boolean.
    Bool {
        /// Boolean payload.
        value: bool,
    },
    /// A quoted Go string.
    String {
        /// String payload.
        value: String,
    },
    /// A signed integer in canonical decimal form and its exact scalar type.
    Int {
        /// Signed scalar type.
        ty: String,
        /// Canonical decimal value.
        value: String,
    },
    /// An unsigned integer in canonical decimal form and its exact scalar type.
    Uint {
        /// Unsigned scalar type.
        ty: String,
        /// Canonical decimal value.
        value: String,
    },
    /// A non-nil byte slice, including an empty slice.
    Bytes {
        /// Byte values.
        value: Vec<u8>,
    },
    /// A typed nil pointer, slice or map.
    Nil {
        /// Type of the nil value.
        ty: GoType,
    },
    /// A non-nil slice literal.
    Slice {
        /// Element type.
        element: GoType,
        /// Elements in order.
        items: Vec<GoValue>,
    },
    /// A non-nil map literal.
    Map {
        /// Key type.
        key: GoType,
        /// Value type.
        element: GoType,
        /// Map entries.
        entries: Vec<(GoValue, GoValue)>,
    },
    /// A named package-local struct literal.
    Struct {
        /// Named struct type.
        ty: String,
        /// Field names and values.
        fields: BTreeMap<String, GoValue>,
    },
    /// A reference to a result or local value saved by an earlier step.
    Saved {
        /// Previously saved binding.
        name: String,
    },
    /// A field of a value saved by an earlier step.
    Field {
        /// Previously saved binding.
        name: String,
        /// Package-local field name.
        field: String,
    },
}

/// A function or a method on a saved receiver.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum GoCall {
    /// A package function.
    Function {
        /// Package function name.
        name: String,
    },
    /// A package method and its saved receiver. `receiver_type.method` is the allowlist key.
    Method {
        /// Saved receiver.
        receiver: String,
        /// Exact package-local receiver type.
        receiver_type: String,
        /// Whether the saved receiver is a pointer.
        pointer: bool,
        /// Method name.
        method: String,
    },
}

/// One expectation on one returned value.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum GoExpectation {
    /// Keep or ignore the value without comparing it.
    Any,
    /// Compare the exact Go type and value.
    Equal {
        /// Expected value.
        value: GoValue,
    },
    /// An error must be nil.
    ErrorNil,
    /// An error must be non-nil.
    ErrorAny,
    /// An error must wrap or equal an allowed package sentinel.
    ErrorIs {
        /// Allowed sentinel name.
        sentinel: String,
    },
}

/// A return position, optionally kept for later steps.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GoReturn {
    /// A unique saved name for the returned value.
    pub save: Option<String>,
    /// The expected value or error.
    pub expect: GoExpectation,
}

/// A step binds a value or calls an allowed operation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum GoStep {
    /// Bind a value to a new local variable.
    Bind {
        /// Name of the new binding.
        name: String,
        /// Value to bind.
        value: GoValue,
    },
    /// Compare an observed value with an expected value.
    Assert {
        /// Value to observe.
        actual: GoValue,
        /// Expected value.
        expected: GoValue,
    },
    /// Call an operation, declaring every return position in order.
    Call {
        /// Function or method.
        call: GoCall,
        /// Arguments in order.
        args: Vec<GoValue>,
        /// Declared return positions.
        returns: Vec<GoReturn>,
    },
}

/// A trace to run in one target package.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GoTrace {
    /// The exact package clause of the indexed target package.
    pub package: String,
    /// Nonempty, ordered operations.
    pub steps: Vec<GoStep>,
}

/// Operations and error sentinels established by the caller against the pinned target.
#[derive(Debug, Clone, Default)]
pub struct GoAllowlist {
    /// Function names or `Receiver.Method` pairs.
    pub operations: BTreeSet<String>,
    /// Package-local sentinel variable names.
    pub sentinels: BTreeSet<String>,
}

/// Structured input cannot be emitted as a supported Go trace.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GoTraceError(&'static str);
impl fmt::Display for GoTraceError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.0)
    }
}
impl std::error::Error for GoTraceError {}
type Result<T> = std::result::Result<T, GoTraceError>;
fn fail<T>(message: &'static str) -> Result<T> {
    Err(GoTraceError(message))
}

fn ident(name: &str) -> Result<()> {
    const KEYWORDS: &[&str] = &[
        "break",
        "default",
        "func",
        "interface",
        "select",
        "case",
        "defer",
        "go",
        "map",
        "struct",
        "chan",
        "else",
        "goto",
        "package",
        "switch",
        "const",
        "fallthrough",
        "if",
        "range",
        "type",
        "continue",
        "for",
        "import",
        "return",
        "var",
        "true",
        "false",
        "nil",
        "iota",
        "_",
        "init",
    ];
    let mut bytes = name.bytes();
    if name.len() > 128
        || name.starts_with("__hypertrial_")
        || !matches!(bytes.next(), Some(b'a'..=b'z' | b'A'..=b'Z' | b'_'))
        || !bytes.all(|b| b.is_ascii_alphanumeric() || b == b'_')
        || KEYWORDS.contains(&name)
    {
        return fail("invalid Go identifier");
    }
    Ok(())
}

fn scalar(name: &str) -> bool {
    matches!(
        name,
        "bool"
            | "string"
            | "byte"
            | "int"
            | "int8"
            | "int16"
            | "int32"
            | "int64"
            | "uint"
            | "uint8"
            | "uint16"
            | "uint32"
            | "uint64"
    )
}
fn ty(value: &GoType, depth: usize) -> Result<String> {
    if depth > MAX_DEPTH {
        return fail("type nesting limit exceeded");
    }
    Ok(match value {
        GoType::Scalar(name) if scalar(name) => name.clone(),
        GoType::Scalar(_) => return fail("unsupported scalar type"),
        GoType::Named(name) => {
            ident(name)?;
            name.clone()
        }
        GoType::Pointer(inner) => format!("*{}", ty(inner, depth + 1)?),
        GoType::Slice(inner) => format!("[]{}", ty(inner, depth + 1)?),
        GoType::Map(key, element) => {
            format!("map[{}]{}", ty(key, depth + 1)?, ty(element, depth + 1)?)
        }
    })
}

struct Writer {
    saved: BTreeMap<String, String>,
    count: usize,
    text: usize,
}
impl Writer {
    fn charge(&mut self, text: usize) -> Result<()> {
        self.count = self
            .count
            .checked_add(1)
            .ok_or(GoTraceError("item limit exceeded"))?;
        self.text = self
            .text
            .checked_add(text)
            .ok_or(GoTraceError("text limit exceeded"))?;
        if self.count > MAX_ITEMS || self.text > MAX_TEXT {
            return fail("trace input limit exceeded");
        }
        Ok(())
    }
    fn read(&self, name: &str) -> Result<&str> {
        self.saved
            .get(name)
            .map(String::as_str)
            .ok_or(GoTraceError("unknown saved value"))
    }
    fn save(&mut self, name: &str, value: String) -> Result<()> {
        ident(name)?;
        if self.saved.insert(name.to_owned(), value).is_some() {
            return fail("duplicate saved value");
        }
        Ok(())
    }
    fn value(&mut self, v: &GoValue, depth: usize) -> Result<String> {
        if depth > MAX_DEPTH {
            return fail("value nesting limit exceeded");
        }
        self.charge(0)?;
        Ok(match v {
            GoValue::Bool { value } => value.to_string(),
            GoValue::String { value } => {
                self.charge(value.len())?;
                serde_json::to_string(value).map_err(|_| GoTraceError("cannot encode string"))?
            }
            GoValue::Int { ty, value } => {
                self.charge(value.len())?;
                let n: i64 = value
                    .parse()
                    .map_err(|_| GoTraceError("invalid signed integer"))?;
                if n.to_string() != *value {
                    return fail("integer is not canonical decimal");
                }
                let in_range = match ty.as_str() {
                    "int" | "int64" => true,
                    "int8" => i8::try_from(n).is_ok(),
                    "int16" => i16::try_from(n).is_ok(),
                    "int32" => i32::try_from(n).is_ok(),
                    _ => false,
                };
                if !in_range {
                    return fail("signed integer type or range unsupported");
                }
                format!("{ty}({value})")
            }
            GoValue::Uint { ty, value } => {
                self.charge(value.len())?;
                let n: u64 = value
                    .parse()
                    .map_err(|_| GoTraceError("invalid unsigned integer"))?;
                if n.to_string() != *value {
                    return fail("integer is not canonical decimal");
                }
                let in_range = match ty.as_str() {
                    "uint" | "uint64" => true,
                    "byte" | "uint8" => u8::try_from(n).is_ok(),
                    "uint16" => u16::try_from(n).is_ok(),
                    "uint32" => u32::try_from(n).is_ok(),
                    _ => false,
                };
                if !in_range {
                    return fail("unsigned integer type or range unsupported");
                }
                format!("{ty}({value})")
            }
            GoValue::Bytes { value } => {
                self.charge(value.len())?;
                format!(
                    "[]byte{{{}}}",
                    value
                        .iter()
                        .map(u8::to_string)
                        .collect::<Vec<_>>()
                        .join(",")
                )
            }
            GoValue::Nil { ty: t } => {
                if !matches!(t, GoType::Pointer(_) | GoType::Slice(_) | GoType::Map(_, _)) {
                    return fail("nil requires pointer, slice or map type");
                }
                let declared = ty(t, 0)?;
                self.charge(declared.len())?;
                format!("({declared})(nil)")
            }
            GoValue::Slice { element, items } => {
                let t = ty(element, 0)?;
                self.charge(t.len())?;
                let vals = items
                    .iter()
                    .map(|i| self.value(i, depth + 1))
                    .collect::<Result<Vec<_>>>()?;
                format!("[]{t}{{{}}}", vals.join(","))
            }
            GoValue::Map {
                key,
                element,
                entries,
            } => {
                let k = ty(key, 0)?;
                let e = ty(element, 0)?;
                self.charge(k.len() + e.len())?;
                let vals = entries
                    .iter()
                    .map(|(k, v)| {
                        Ok(format!(
                            "{}:{}",
                            self.value(k, depth + 1)?,
                            self.value(v, depth + 1)?
                        ))
                    })
                    .collect::<Result<Vec<_>>>()?;
                format!("map[{k}]{e}{{{}}}", vals.join(","))
            }
            GoValue::Struct { ty: name, fields } => {
                ident(name)?;
                let vals = fields
                    .iter()
                    .map(|(k, v)| {
                        ident(k)?;
                        Ok(format!("{k}:{}", self.value(v, depth + 1)?))
                    })
                    .collect::<Result<Vec<_>>>()?;
                format!("{name}{{{}}}", vals.join(","))
            }
            GoValue::Saved { name } => self.read(name)?.to_owned(),
            GoValue::Field { name, field } => {
                ident(field)?;
                format!("{}.{field}", self.read(name)?)
            }
        })
    }
}

/// A validated package in a pinned local snapshot. Revalidate immediately before execution.
pub struct GoPackage {
    digest: Digest,
    directory: std::path::PathBuf,
    name: String,
}
impl GoPackage {
    /// Full snapshot digest checked during validation.
    pub fn digest(&self) -> Digest {
        self.digest
    }
    /// Package directory relative to the validated snapshot.
    pub fn directory(&self) -> &Path {
        &self.directory
    }
    /// Package clause shared by all checked Go files.
    pub fn name(&self) -> &str {
        &self.name
    }
}

/// Parse every Go file directly in a package directory and reject package declarations
/// that shadow predeclared names used by generated code. The complete snapshot digest
/// must match before and after validation. The caller must use that same snapshot for execution.
pub fn validate_go_package(root: &Path, relative: &Path, expected: Digest) -> Result<GoPackage> {
    if relative.is_absolute()
        || relative
            .components()
            .any(|c| !matches!(c, std::path::Component::Normal(_)))
    {
        return fail("invalid package directory");
    }
    if crate::snapshot_digest(root).map_err(|_| GoTraceError("cannot hash snapshot"))? != expected {
        return fail("snapshot digest mismatch");
    }
    let dir = root.join(relative);
    let mut parser = tree_sitter::Parser::new();
    parser
        .set_language(&tree_sitter_go::LANGUAGE.into())
        .map_err(|_| GoTraceError("Go parser unavailable"))?;
    let mut found = false;
    let mut package_name: Option<String> = None;
    for entry in
        std::fs::read_dir(dir).map_err(|_| GoTraceError("package directory unavailable"))?
    {
        let entry = entry.map_err(|_| GoTraceError("package entry unavailable"))?;
        let name = entry
            .file_name()
            .into_string()
            .map_err(|_| GoTraceError("invalid package filename"))?;
        if !name.ends_with(".go") || name.ends_with("_test.go") || name.starts_with(['.', '_']) {
            continue;
        }
        if !entry
            .file_type()
            .map_err(|_| GoTraceError("invalid file"))?
            .is_file()
        {
            return fail("unsafe Go file");
        }
        let bytes = std::fs::read(entry.path()).map_err(|_| GoTraceError("cannot read Go file"))?;
        if bytes.len() > 1024 * 1024 {
            return fail("Go source exceeds limit");
        }
        let tree = parser
            .parse(&bytes, None)
            .ok_or(GoTraceError("cannot parse Go source"))?;
        if tree.root_node().has_error() {
            return fail("invalid Go source");
        }
        found = true;
        let mut cursor = tree.root_node().walk();
        let mut pending: Vec<_> = tree.root_node().named_children(&mut cursor).collect();
        while let Some(node) = pending.pop() {
            if node.kind() == "package_clause" {
                let mut walk = node.walk();
                let name = node
                    .named_children(&mut walk)
                    .next()
                    .ok_or(GoTraceError("missing package name"))?;
                let name = name
                    .utf8_text(&bytes)
                    .map_err(|_| GoTraceError("invalid package name"))?;
                ident(name)?;
                if package_name.as_deref().is_some_and(|other| other != name) {
                    return fail("inconsistent package names");
                }
                package_name = Some(name.to_owned());
            }
            if matches!(
                node.kind(),
                "function_declaration" | "type_spec" | "type_alias" | "var_spec" | "const_spec"
            ) {
                let mut walk = node.walk();
                for name in node.children_by_field_name("name", &mut walk) {
                    let word = name
                        .utf8_text(&bytes)
                        .map_err(|_| GoTraceError("invalid source text"))?;
                    if matches!(
                        word,
                        "nil"
                            | "true"
                            | "false"
                            | "bool"
                            | "string"
                            | "byte"
                            | "int"
                            | "int8"
                            | "int16"
                            | "int32"
                            | "int64"
                            | "uint"
                            | "uint8"
                            | "uint16"
                            | "uint32"
                            | "uint64"
                            | "error"
                    ) {
                        return fail("package shadows a predeclared name");
                    }
                }
            }
            if matches!(
                node.kind(),
                "var_declaration"
                    | "var_spec_list"
                    | "const_declaration"
                    | "const_spec_list"
                    | "type_declaration"
                    | "type_spec_list"
            ) {
                let mut walk = node.walk();
                pending.extend(node.named_children(&mut walk));
            }
        }
    }
    if !found
        || crate::snapshot_digest(root).map_err(|_| GoTraceError("cannot hash snapshot"))?
            != expected
    {
        return fail("empty or changed package snapshot");
    }
    Ok(GoPackage {
        digest: expected,
        directory: relative.to_path_buf(),
        name: package_name.ok_or(GoTraceError("missing package name"))?,
    })
}

/// Generate a deterministic in-package Go test. The allowlist must come from the pinned index.
/// A successful generation does not mean the test compiles, runs, or passes.
pub fn generate_go_trace(
    trace: &GoTrace,
    allowed: &GoAllowlist,
    package: &GoPackage,
) -> Result<String> {
    ident(&trace.package)?;
    if trace.package != package.name {
        return fail("trace package does not match pinned package");
    }
    if trace.steps.is_empty() || trace.steps.len() > MAX_STEPS {
        return fail("step count outside supported range");
    }
    let mut w = Writer {
        saved: BTreeMap::new(),
        count: 0,
        text: 0,
    };
    let mut out = format!(
        "package {}\n\nimport (\n __hypertrial_errors \"errors\"\n __hypertrial_reflect \"reflect\"\n __hypertrial_testing \"testing\"\n)\n\nfunc TestHypertrialGenerated(__hypertrial_t *__hypertrial_testing.T) {{\n _ = __hypertrial_errors.Is\n _ = __hypertrial_reflect.DeepEqual\n",
        trace.package
    );
    for (i, step) in trace.steps.iter().enumerate() {
        w.charge(0)?;
        match step {
            GoStep::Bind { name, value } => {
                let expression = w.value(value, 0)?;
                let local = format!("__hypertrial_v_{i}_0");
                w.save(name, local.clone())?;
                writeln!(out, " {local} := {expression}\n _ = {local}").unwrap();
            }
            GoStep::Assert { actual, expected } => {
                let a = w.value(actual, 0)?;
                let b = w.value(expected, 0)?;
                writeln!(out," if !__hypertrial_reflect.DeepEqual({a}, {b}) {{ __hypertrial_t.Fatalf(\"step {i}: value mismatch\") }}").unwrap();
            }
            GoStep::Call {
                call,
                args,
                returns,
            } => {
                let operation = match call {
                    GoCall::Function { name } => {
                        ident(name)?;
                        if !allowed.operations.contains(name) {
                            return fail("operation is not allowed");
                        }
                        name.clone()
                    }
                    GoCall::Method {
                        receiver,
                        receiver_type,
                        pointer,
                        method,
                    } => {
                        ident(receiver_type)?;
                        ident(method)?;
                        if !allowed
                            .operations
                            .contains(&format!("{receiver_type}.{method}"))
                        {
                            return fail("operation is not allowed");
                        }
                        let r = w.read(receiver)?;
                        let prefix = if *pointer { "*" } else { "" };
                        writeln!(out, " var _ *{prefix}{receiver_type} = &{r}").unwrap();
                        format!("{r}.{method}")
                    }
                };
                let arguments = args
                    .iter()
                    .map(|v| w.value(v, 0))
                    .collect::<Result<Vec<_>>>()?
                    .join(",");
                if returns.len() > 64 {
                    return fail("too many return values");
                }
                if returns.is_empty() {
                    return fail("return positions must be explicit");
                }
                let locals = (0..returns.len())
                    .map(|n| format!("__hypertrial_v_{i}_{n}"))
                    .collect::<Vec<_>>();
                writeln!(out, " {} := {operation}({arguments})", locals.join(",")).unwrap();
                for (position, (local, ret)) in locals.iter().zip(returns).enumerate() {
                    writeln!(out, " _ = {local}").unwrap();
                    let error = format!("__hypertrial_err_{i}_{position}");
                    if matches!(
                        ret.expect,
                        GoExpectation::ErrorNil
                            | GoExpectation::ErrorAny
                            | GoExpectation::ErrorIs { .. }
                    ) {
                        writeln!(out, " var {error} interface {{ Error() string }} = {local}")
                            .unwrap();
                    }
                    match &ret.expect {
                        GoExpectation::Any => (),
                        GoExpectation::Equal { value } => { let expected=w.value(value,0)?; writeln!(out," if !__hypertrial_reflect.DeepEqual({local}, {expected}) {{ __hypertrial_t.Fatalf(\"step {i}: value mismatch\") }}").unwrap(); },
                        GoExpectation::ErrorNil => writeln!(out," if {error} != nil {{ __hypertrial_t.Fatalf(\"step {i}: expected nil error\") }}").unwrap(),
                        GoExpectation::ErrorAny => writeln!(out," if {error} == nil {{ __hypertrial_t.Fatalf(\"step {i}: expected error\") }}").unwrap(),
                        GoExpectation::ErrorIs { sentinel } => {ident(sentinel)?; if !allowed.sentinels.contains(sentinel) {return fail("sentinel is not allowed");} writeln!(out," if !__hypertrial_errors.Is({error}, {sentinel}) {{ __hypertrial_t.Fatalf(\"step {i}: unexpected error\") }}").unwrap();},
                    }
                }
                for (local, ret) in locals.into_iter().zip(returns) {
                    if let Some(name) = &ret.save {
                        w.save(name, local)?;
                    }
                }
            }
        }
        if out.len() > MAX_OUTPUT {
            return fail("generated output limit exceeded");
        }
    }
    out.push_str("}\n");
    if out.len() > MAX_OUTPUT {
        return fail("generated output limit exceeded");
    }
    Ok(out)
}
