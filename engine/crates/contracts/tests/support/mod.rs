//! Generators, JSON editors and oracles for the property tests of this crate. Nothing here is a test.
//!
//! The sentence templates below are the ones documented in `src/sentence.rs` and the brief. They are restated here
//! so that a test can check a stored sentence against an independent rendering.

#![allow(dead_code)]

use hypertrial_contracts::{Record, RecordError};
use proptest::collection::{btree_set, vec};
use proptest::prelude::*;
use serde_json::{Map, Value, json};
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};

/// A full target commit. Every fixture record names it.
pub const REV: &str = "246b8b2f94f7004707a42582b1560eba41178ea7";

/// The largest integer a record may hold, ±(2^53 - 1).
pub const MAX_SAFE: i64 = (1 << 53) - 1;

/// The seven edges of the brief's edge table: (edge, from kind, to kind).
pub const EDGE_TABLE: [(&str, &str, &str); 7] = [
    ("depends_on", "claim", "claim"),
    ("rests_on", "claim", "assumption"),
    ("cites", "claim", "source"),
    ("derives", "claim", "obligation"),
    ("discharges", "check", "obligation"),
    ("evidences", "result", "check"),
    ("succeeds", "claim", "claim"),
];

/// The six node kinds, by wire value.
pub const NODE_KINDS: [&str; 6] = [
    "claim",
    "assumption",
    "source",
    "obligation",
    "check",
    "result",
];

/// The closed vocabularies of the brief, by field name.
pub const VOCABULARIES: &[(&str, &[&str])] = &[
    ("basis", &["stated", "inferred"]),
    ("status", &["proposed", "observed", "corroborated"]),
    ("role", &["code", "doc", "test"]),
    (
        "method",
        &["test", "trace", "model_check", "proof", "ruling"],
    ),
    ("outcome", &["passed", "failed", "error"]),
    ("control_outcome", &["passed", "failed", "error"]),
    ("artifact", &["model", "source", "mir", "executable"]),
    ("degree", &["none", "sampled", "bounded", "universal"]),
    (
        "correspondence",
        &["unknown", "assumed", "tested", "proved"],
    ),
    ("match", &["same_subject", "proposed"]),
];

/// The fixture's check (`check-full-enqueue`) shape: one trace used for body and failing control.
const TRACE: &str = r#"{"steps":[{"call":{"operation":"waiting_queue.WaitingQueue.enqueue","args":[]},"expect":{"returns":null},"observations":[]}]}"#;

// ---------------------------------------------------------------------------------------------------------------------
// Parsing and rendering
// ---------------------------------------------------------------------------------------------------------------------

/// The waiting-queue fixture as JSON values, in file order.
pub fn fixture_values() -> Vec<Value> {
    serde_json::from_str(include_str!("../fixtures/waiting_queue.json"))
        .expect("the fixture is a JSON array")
}

/// Validates a parsed JSON value as one record.
pub fn parse(value: &Value) -> Result<Record, RecordError> {
    Record::from_value(value)
}

/// The canonical bytes of a record, as text.
pub fn canonical_text(record: &Record) -> String {
    let bytes = record.canonical_bytes().expect("a record serializes");
    String::from_utf8(bytes).expect("canonical bytes are UTF-8")
}

/// A check record as JSON text whose witness argument list holds `args`, which is the text between the brackets.
pub fn check_text(args: &str) -> String {
    format!(
        r#"{{"type":"check","id":"check-1","revision":"{REV}","provenance":"engine","method":"test","body":{TRACE},"failing_control":{TRACE},"witness":{{"steps":[{{"call":{{"operation":"waiting_queue.WaitingQueue.enqueue","args":[{args}]}},"expect":{{"returns":null}},"observations":[]}}]}}}}"#
    )
}

/// The text of `value` at a JSON pointer, or `""` when absent.
pub fn text_at<'a>(value: &'a Value, pointer: &str) -> &'a str {
    value.pointer(pointer).and_then(Value::as_str).unwrap_or("")
}

// ---------------------------------------------------------------------------------------------------------------------
// Sentence oracles and resynchronisation
// ---------------------------------------------------------------------------------------------------------------------

/// The documented sentence of a claim: `<subject>: when <condition>, <guarantee>.`
pub fn claim_sentence(subject: &str, condition: &str, guarantee: &str) -> String {
    format!("{subject}: when {condition}, {guarantee}.")
}

/// The documented sentence of an assumption: `Assumption for <subject>: <condition>.`
pub fn assumption_sentence(subject: &str, condition: &str) -> String {
    format!("Assumption for {subject}: {condition}.")
}

/// The documented sentence of an obligation: `Obligation for <subject>: when <condition>, <guarantee>.`
pub fn obligation_sentence(subject: &str, condition: &str, guarantee: &str) -> String {
    format!("Obligation for {subject}: when {condition}, {guarantee}.")
}

/// Recomputes the stored sentence of a claim, assumption or obligation JSON value from its statement, so an edited
/// statement stays valid. Other records are left alone.
pub fn resync(value: &mut Value) {
    let sentence = match value["type"].as_str() {
        Some("claim") => claim_sentence(
            text_at(value, "/statement/subject"),
            text_at(value, "/statement/condition"),
            text_at(value, "/statement/guarantee"),
        ),
        Some("obligation") => obligation_sentence(
            text_at(value, "/statement/subject"),
            text_at(value, "/statement/condition"),
            text_at(value, "/statement/guarantee"),
        ),
        Some("assumption") => assumption_sentence(
            text_at(value, "/statement/subject"),
            text_at(value, "/statement/condition"),
        ),
        _ => return,
    };
    value["sentence"] = json!(sentence);
}

// ---------------------------------------------------------------------------------------------------------------------
// Strategies for valid values
// ---------------------------------------------------------------------------------------------------------------------

/// Trims and strips trailing `.`, `!` and `?` until neither changes the text, so the result is a valid `Text`.
pub fn normalise_text(raw: &str) -> String {
    let mut text = raw.to_owned();
    loop {
        let next = text.trim().trim_end_matches(['.', '!', '?']).to_owned();
        if next.len() == text.len() {
            break;
        }
        text = next;
    }
    if text.is_empty() {
        "x".to_owned()
    } else {
        text
    }
}

/// Free text that satisfies the `Text` rule, with Unicode.
pub fn arb_text() -> impl Strategy<Value = String> {
    "\\PC{1,40}".prop_map(|raw| normalise_text(&raw))
}

/// A record identifier that satisfies the identifier rule.
pub fn arb_id() -> impl Strategy<Value = String> {
    "[a-z0-9][a-z0-9._-]{0,63}"
}

/// A symbol such as `waiting_queue.WaitingQueue.enqueue`.
pub fn arb_symbol() -> impl Strategy<Value = String> {
    "[A-Za-z_][A-Za-z0-9_]{0,8}(\\.[A-Za-z_][A-Za-z0-9_]{0,8}){0,3}"
}

/// A normalised relative path to a Python or Markdown file.
pub fn arb_relpath() -> impl Strategy<Value = String> {
    "[a-z]{1,6}(/[a-z]{1,6}){0,3}\\.(py|md)"
}

/// A full commit id, 40 or 64 lowercase hex digits.
pub fn arb_revision() -> impl Strategy<Value = String> {
    prop_oneof!["[0-9a-f]{40}", "[0-9a-f]{64}"]
}

/// A SHA-256 digest as lowercase hex.
pub fn arb_hex64() -> impl Strategy<Value = String> {
    "[0-9a-f]{64}"
}

/// Formats micro-dollars as the wire form of a cost.
pub fn cost_string(micro: u64) -> String {
    format!("{}.{:06}", micro / 1_000_000, micro % 1_000_000)
}

pub fn arb_provenance() -> impl Strategy<Value = Value> {
    prop_oneof![
        Just(json!("engine")),
        (arb_text(), arb_text(), arb_id(), 0_u64..=1_000_000_000_000).prop_map(
            |(model, prompt_version, call, micro)| json!({
                "model": model,
                "prompt_version": prompt_version,
                "call": call,
                "cost_usd": cost_string(micro),
            })
        ),
    ]
}

/// A JSON scalar allowed in a trace: null, a boolean, a safe integer, or any string.
pub fn arb_scalar() -> impl Strategy<Value = Value> {
    prop_oneof![
        Just(Value::Null),
        any::<bool>().prop_map(Value::Bool),
        (-MAX_SAFE..=MAX_SAFE).prop_map(|n| json!(n)),
        any::<String>().prop_map(Value::String),
    ]
}

fn arb_call() -> impl Strategy<Value = Value> {
    (arb_symbol(), vec(arb_scalar(), 0..3))
        .prop_map(|(operation, args)| json!({"operation": operation, "args": args}))
}

fn arb_expect() -> impl Strategy<Value = Value> {
    prop_oneof![
        arb_scalar().prop_map(|value| json!({"returns": value})),
        arb_symbol().prop_map(|symbol| json!({"raises": symbol})),
    ]
}

fn arb_observation() -> impl Strategy<Value = Value> {
    (arb_symbol(), arb_scalar()).prop_map(|(name, value)| json!({"name": name, "value": value}))
}

fn arb_step() -> impl Strategy<Value = Value> {
    (arb_call(), arb_expect(), vec(arb_observation(), 0..3)).prop_map(
        |(call, expect, observations)| {
            json!({"call": call, "expect": expect, "observations": observations})
        },
    )
}

/// A trace of one to three steps.
pub fn arb_trace() -> impl Strategy<Value = Value> {
    vec(arb_step(), 1..=3).prop_map(|steps| json!({"steps": steps}))
}

/// A closed-vocabulary value for `field`, chosen from the field's own vocabulary.
pub fn arb_wire(field: &'static str) -> impl Strategy<Value = &'static str> {
    let vocabulary = VOCABULARIES
        .iter()
        .find(|(name, _)| *name == field)
        .map(|(_, values)| *values)
        .expect("a known vocabulary");
    proptest::sample::select(vocabulary)
}

/// Builds a record of `kind` from its common fields and its own fields.
fn record_of(kind: &str, id: String, revision: String, provenance: Value, fields: Value) -> Value {
    let mut value = json!({"type": kind, "id": id, "revision": revision, "provenance": provenance});
    if let (Some(target), Value::Object(extra)) = (value.as_object_mut(), fields) {
        target.extend(extra);
    }
    value
}

pub fn arb_claim() -> impl Strategy<Value = Value> {
    (
        arb_id(),
        arb_revision(),
        arb_provenance(),
        arb_symbol(),
        arb_wire("basis"),
        arb_wire("status"),
        arb_text(),
        arb_text(),
    )
        .prop_map(
            |(id, revision, provenance, subject, basis, status, condition, guarantee)| {
                let fields = json!({
                    "subject": subject,
                    "basis": basis,
                    "status": status,
                    "statement": {"subject": subject, "condition": condition, "guarantee": guarantee},
                    "sentence": "",
                });
                let mut value = record_of("claim", id, revision, provenance, fields);
                resync(&mut value);
                value
            },
        )
}

pub fn arb_assumption() -> impl Strategy<Value = Value> {
    (
        arb_id(),
        arb_revision(),
        arb_provenance(),
        arb_symbol(),
        arb_text(),
        arb_text(),
    )
        .prop_map(
            |(id, revision, provenance, subject, condition, invalidated_when)| {
                let fields = json!({
                    "statement": {"subject": subject, "condition": condition},
                    "sentence": "",
                    "invalidated_when": invalidated_when,
                });
                let mut value = record_of("assumption", id, revision, provenance, fields);
                resync(&mut value);
                value
            },
        )
}

pub fn arb_obligation() -> impl Strategy<Value = Value> {
    (
        arb_id(),
        arb_revision(),
        arb_provenance(),
        arb_symbol(),
        arb_text(),
        arb_text(),
    )
        .prop_map(|(id, revision, provenance, subject, condition, guarantee)| {
            let fields = json!({
                "statement": {"subject": subject, "condition": condition, "guarantee": guarantee},
                "sentence": "",
            });
            let mut value = record_of("obligation", id, revision, provenance, fields);
            resync(&mut value);
            value
        })
}

pub fn arb_source() -> impl Strategy<Value = Value> {
    (
        arb_id(),
        arb_revision(),
        arb_provenance(),
        arb_relpath(),
        1_u32..=500,
        0_u32..=500,
        arb_wire("role"),
        arb_hex64(),
    )
        .prop_map(
            |(id, revision, provenance, path, start, extra, role, digest)| {
                let fields = json!({
                    "path": path,
                    "lines": {"start": start, "end": start + extra},
                    "role": role,
                    "content_digest": digest,
                });
                record_of("source", id, revision, provenance, fields)
            },
        )
}

pub fn arb_check() -> impl Strategy<Value = Value> {
    (
        arb_id(),
        arb_revision(),
        arb_provenance(),
        arb_wire("method"),
        arb_trace(),
        arb_trace(),
        arb_trace(),
    )
        .prop_map(
            |(id, revision, provenance, method, body, control, witness)| {
                let fields = json!({
                    "method": method,
                    "body": body,
                    "failing_control": control,
                    "witness": witness,
                });
                record_of("check", id, revision, provenance, fields)
            },
        )
}

/// A coverage record: a degree, and two lists of distinct, disjoint symbols, each sorted as the record requires.
pub fn arb_coverage() -> impl Strategy<Value = Value> {
    (arb_wire("degree"), btree_set(arb_symbol(), 0..6)).prop_map(|(degree, set)| {
        let (reached, gaps): (Vec<String>, Vec<String>) = set.into_iter().enumerate().fold(
            (Vec::new(), Vec::new()),
            |(mut reached, mut gaps), (index, symbol)| {
                if index % 2 == 0 {
                    reached.push(symbol);
                } else {
                    gaps.push(symbol);
                }
                (reached, gaps)
            },
        );
        json!({"degree": degree, "reached": reached, "gaps": gaps})
    })
}

pub fn arb_result() -> impl Strategy<Value = Value> {
    (
        arb_id(),
        arb_revision(),
        arb_provenance(),
        arb_wire("outcome"),
        arb_wire("control_outcome"),
        any::<bool>(),
        arb_wire("artifact"),
        arb_wire("method"),
        arb_coverage(),
        arb_wire("correspondence"),
        arb_hex64(),
    )
        .prop_map(
            |(
                id,
                revision,
                provenance,
                outcome,
                control_outcome,
                witness_reached,
                artifact,
                method,
                coverage,
                correspondence,
                digest,
            )| {
                let fields = json!({
                    "outcome": outcome,
                    "control_outcome": control_outcome,
                    "witness_reached": witness_reached,
                    "artifact": artifact,
                    "method": method,
                    "coverage": coverage,
                    "correspondence": correspondence,
                    "log_digest": digest,
                });
                record_of("result", id, revision, provenance, fields)
            },
        )
}

/// The same revision with its last digit changed, so the result differs from `revision`.
pub fn differing_revision(revision: &str) -> String {
    let mut chars: Vec<char> = revision.chars().collect();
    let last = chars.pop().expect("a revision is not empty");
    chars.push(if last == 'a' { 'b' } else { 'a' });
    chars.into_iter().collect()
}

pub fn arb_edge() -> impl Strategy<Value = Value> {
    (
        proptest::sample::select(&EDGE_TABLE[..]),
        arb_id(),
        arb_revision(),
        arb_provenance(),
        arb_id(),
        arb_id(),
        arb_revision(),
        arb_hex64(),
        arb_wire("match"),
    )
        .prop_map(
            |(
                (edge, _, _),
                id,
                revision,
                provenance,
                from,
                to,
                to_revision,
                to_digest,
                matched,
            )| {
                let fields = if edge == "succeeds" {
                    let to_revision = if to_revision == revision {
                        differing_revision(&revision)
                    } else {
                        to_revision
                    };
                    json!({
                        "from": from,
                        "to": to,
                        "to_revision": to_revision,
                        "to_digest": to_digest,
                        "match": matched,
                    })
                } else {
                    json!({"from": from, "to": to})
                };
                record_of(edge, id, revision, provenance, fields)
            },
        )
}

/// Any node record.
pub fn arb_node() -> impl Strategy<Value = Value> {
    prop_oneof![
        arb_claim(),
        arb_assumption(),
        arb_obligation(),
        arb_source(),
        arb_check(),
        arb_result(),
    ]
}

/// Any valid record of the thirteen kinds.
pub fn arb_record() -> impl Strategy<Value = Value> {
    prop_oneof![arb_node(), arb_edge()]
}

// ---------------------------------------------------------------------------------------------------------------------
// Paths and JSON editing
// ---------------------------------------------------------------------------------------------------------------------

/// The dotted path an error reports, such as `witness.steps.0.call.args.0`.
pub fn dotted(path: &[String]) -> String {
    path.join(".")
}

/// The value at `path`, where an object key or an array index is one segment.
pub fn at<'a>(value: &'a Value, path: &[String]) -> &'a Value {
    path.iter().fold(value, |node, segment| match node {
        Value::Array(items) => &items[segment.parse::<usize>().expect("an array index")],
        other => &other[segment.as_str()],
    })
}

/// The value at `path`, mutable.
pub fn node_mut<'a>(value: &'a mut Value, path: &[String]) -> &'a mut Value {
    let mut node = value;
    for segment in path {
        node = match node {
            Value::Array(items) => &mut items[segment.parse::<usize>().expect("an array index")],
            other => &mut other[segment.as_str()],
        };
    }
    node
}

fn collect_paths(
    value: &Value,
    path: &mut Vec<String>,
    leaves_only: bool,
    out: &mut Vec<Vec<String>>,
) {
    let container = matches!(value, Value::Object(_) | Value::Array(_));
    if !path.is_empty() && (!leaves_only || !container) {
        out.push(path.clone());
    }
    match value {
        Value::Object(map) => {
            for (key, child) in map {
                path.push(key.clone());
                collect_paths(child, path, leaves_only, out);
                path.pop();
            }
        }
        Value::Array(items) => {
            for (index, child) in items.iter().enumerate() {
                path.push(index.to_string());
                collect_paths(child, path, leaves_only, out);
                path.pop();
            }
        }
        _ => {}
    }
}

/// Every non-root path of `value`, containers included.
pub fn all_paths(value: &Value) -> Vec<Vec<String>> {
    let mut out = Vec::new();
    collect_paths(value, &mut Vec::new(), false, &mut out);
    out
}

/// Every path to a scalar of `value`.
pub fn leaves(value: &Value) -> Vec<Vec<String>> {
    let mut out = Vec::new();
    collect_paths(value, &mut Vec::new(), true, &mut out);
    out
}

/// The number of objects in `value`, counting the root.
pub fn object_count(value: &Value) -> usize {
    match value {
        Value::Object(map) => 1 + map.values().map(object_count).sum::<usize>(),
        Value::Array(items) => items.iter().map(object_count).sum(),
        _ => 0,
    }
}

/// A copy of `value` with the object key at `path` removed.
pub fn without_key(value: &Value, path: &[String]) -> Value {
    let mut out = value.clone();
    let (key, parent) = path.split_last().expect("a non-root path");
    node_mut(&mut out, parent)
        .as_object_mut()
        .expect("the parent is an object")
        .remove(key);
    out
}

/// A copy of `value` with `field` added to the object at `path`, which is the root when `path` is empty.
pub fn with_extra(value: &Value, path: &[String], field: &str) -> Value {
    let mut out = value.clone();
    node_mut(&mut out, path)
        .as_object_mut()
        .expect("the target is an object")
        .insert(field.to_owned(), json!(1));
    out
}

/// A different value of the same broad JSON kind, which the parser must refuse where it expects another kind. Scalar
/// positions are excluded by the caller, since a scalar accepts most kinds.
pub fn wrong_kind(value: &Value) -> Value {
    match value {
        Value::String(_) => json!(42),
        Value::Number(_) => json!("x"),
        Value::Object(_) => json!("x"),
        Value::Array(_) => json!({}),
        Value::Bool(_) | Value::Null => json!([]),
    }
}

/// Whether a path sits in a scalar position, where the parser accepts any scalar kind.
pub fn is_scalar_position(path: &[String]) -> bool {
    path.iter()
        .any(|segment| matches!(segment.as_str(), "args" | "returns" | "value"))
}

// ---------------------------------------------------------------------------------------------------------------------
// Perturbation: a valid edit of one field, for digest sensitivity
// ---------------------------------------------------------------------------------------------------------------------

fn alternative_wire(field: &str, current: &str) -> Option<&'static str> {
    VOCABULARIES
        .iter()
        .find(|(name, _)| *name == field)
        .and_then(|(_, values)| values.iter().copied().find(|value| *value != current))
}

/// A string that differs from `current` and still satisfies the rule of its field, or `None` when the field has no
/// such edit (sentences, types, coverage items, the one provenance string).
fn perturb_string(name: &str, path: &[String], current: &str) -> Option<Value> {
    // The coverage degree is editable; the symbols inside coverage are not, since a changed symbol must stay sorted.
    let symbol_in_coverage = path.iter().any(|segment| segment == "coverage") && name != "degree";
    if symbol_in_coverage || matches!(name, "sentence" | "type" | "provenance") {
        return None;
    }
    if let Some(next) = alternative_wire(name, current) {
        return Some(json!(next));
    }
    match name {
        "artifact" => None,
        "cost_usd" => Some(json!(if current == "0.000001" {
            "0.000002"
        } else {
            "0.000001"
        })),
        "revision" | "to_revision" | "content_digest" | "to_digest" | "log_digest" => {
            let mut chars: Vec<char> = current.chars().collect();
            let last = chars.pop()?;
            chars.push(if last == 'a' { 'b' } else { 'a' });
            Some(json!(chars.into_iter().collect::<String>()))
        }
        _ => {
            let mut chars: Vec<char> = current.chars().collect();
            let replacement = if chars.last() == Some(&'z') { 'y' } else { 'z' };
            chars.pop();
            chars.push(replacement);
            Some(json!(chars.into_iter().collect::<String>()))
        }
    }
}

/// A copy of a valid record with the scalar at `path` changed to another value that keeps the record valid, with
/// its sentence regenerated. `None` when no valid edit exists for that leaf.
pub fn perturb(record: &Value, path: &[String]) -> Option<Value> {
    let name = path.last()?.as_str();
    let kind = record["type"].as_str()?;
    let current = at(record, path).clone();
    let next = match &current {
        Value::Bool(flag) => json!(!flag),
        Value::Null => json!(true),
        Value::Number(number) => {
            let n = number.as_i64()?;
            let shifted = match name {
                "start" if n > 1 => n - 1,
                "start" => return None,
                "end" => n + 1,
                _ if n < MAX_SAFE => n + 1,
                _ => n - 1,
            };
            json!(shifted)
        }
        Value::String(text) => perturb_string(name, path, text)?,
        _ => return None,
    };
    let mut out = record.clone();
    *node_mut(&mut out, path) = next.clone();
    if kind == "claim" && (path == ["subject"] || path == ["statement", "subject"]) {
        out["subject"] = next.clone();
        out["statement"]["subject"] = next;
    }
    resync(&mut out);
    if parse(&out).is_ok() {
        return Some(out);
    }
    // The edit broke a rule between fields: a revision equal to the edge's own, for instance. Try other trailing hex
    // digits before giving up, so that a valid edit exists for every hex field.
    let Value::String(text) = &current else {
        return None;
    };
    for digit in "0123456789abcdef".chars() {
        let mut chars: Vec<char> = text.chars().collect();
        chars.pop()?;
        chars.push(digit);
        let candidate: String = chars.into_iter().collect();
        if &candidate == text {
            continue;
        }
        let mut out = record.clone();
        *node_mut(&mut out, path) = json!(candidate);
        if parse(&out).is_ok() {
            return Some(out);
        }
    }
    None
}

// ---------------------------------------------------------------------------------------------------------------------
// Scrambled text: the same JSON with other key order, whitespace and optionally a duplicate key
// ---------------------------------------------------------------------------------------------------------------------

fn mix(seed: u64, key: &str) -> u64 {
    let mut hasher = DefaultHasher::new();
    seed.hash(&mut hasher);
    key.hash(&mut hasher);
    hasher.finish()
}

struct Writer {
    seed: u64,
    duplicate_at: Option<usize>,
    seen: usize,
    out: String,
}

impl Writer {
    fn gap(&mut self) {
        const GAPS: [&str; 4] = ["", " ", "\n\t ", "\r\n"];
        let pick = (self.out.len() as u64 ^ self.seed) % 4;
        self.out
            .push_str(GAPS[usize::try_from(pick).expect("small index")]);
    }

    fn member(&mut self, key: &str, value: &Value, seed: u64) {
        self.out
            .push_str(&serde_json::to_string(key).expect("keys serialize"));
        self.gap();
        self.out.push(':');
        self.gap();
        self.value(value, mix(seed, key));
    }

    fn value(&mut self, value: &Value, seed: u64) {
        match value {
            Value::Object(map) => {
                let index = self.seen;
                self.seen += 1;
                let mut keys: Vec<&String> = map.keys().collect();
                keys.sort_by_key(|key| mix(seed, key.as_str()));
                self.out.push('{');
                self.gap();
                for (position, key) in keys.iter().enumerate() {
                    if position > 0 {
                        self.out.push(',');
                        self.gap();
                    }
                    self.member(key, &map[key.as_str()], seed);
                    if position == 0 && self.duplicate_at == Some(index) {
                        self.out.push(',');
                        self.gap();
                        self.member(key, &map[key.as_str()], seed);
                    }
                }
                self.gap();
                self.out.push('}');
            }
            Value::Array(items) => {
                self.out.push('[');
                self.gap();
                for (position, item) in items.iter().enumerate() {
                    if position > 0 {
                        self.out.push(',');
                        self.gap();
                    }
                    self.value(item, mix(seed, &position.to_string()));
                }
                self.gap();
                self.out.push(']');
            }
            scalar => self
                .out
                .push_str(&serde_json::to_string(scalar).expect("scalars serialize")),
        }
    }
}

/// `value` as JSON text with object keys in an order chosen by `seed`, whitespace chosen by `seed`, and, when
/// `duplicate_at` names a pre-order object index, that object's first key written twice.
pub fn scrambled(value: &Value, seed: u64, duplicate_at: Option<usize>) -> String {
    let mut writer = Writer {
        seed,
        duplicate_at,
        seen: 0,
        out: String::new(),
    };
    writer.value(value, seed);
    writer.out
}

/// Sorts `items` by a key derived from `seed`, a deterministic shuffle.
pub fn shuffled<T>(mut items: Vec<T>, seed: u64, key: impl Fn(&T) -> String) -> Vec<T> {
    items.sort_by_key(|item| mix(seed, &key(item)));
    items
}

/// Any JSON value, including nested containers, floats and unusual strings.
pub fn arb_json() -> impl Strategy<Value = Value> {
    let leaf = prop_oneof![
        Just(Value::Null),
        any::<bool>().prop_map(Value::Bool),
        any::<i64>().prop_map(|n| json!(n)),
        (-1.0e300_f64..1.0e300_f64).prop_map(|x| json!(x)),
        any::<String>().prop_map(Value::String),
    ];
    leaf.prop_recursive(4, 48, 4, |inner| {
        prop_oneof![
            vec(inner.clone(), 0..4).prop_map(Value::Array),
            proptest::collection::btree_map("[a-z]{0,4}", inner, 0..4)
                .prop_map(|map| Value::Object(map.into_iter().collect::<Map<String, Value>>())),
        ]
    })
}
