//! Prompts for the model stages. One module per stage, each with its `prompt_version`, its JSON Schema for the reply and
//! a builder. A builder returns the instruction text and the parts it sends: target files are read only through
//! [`Snapshot::read_source`], and records only as their canonical JSON.
//!
//! A prompt tells the model only what validation enforces. No prompt asks for a basis, an identifier, a status or a
//! sentence: the engine sets those. Items the model refers to are numbered in the prompt, and the reply refers to them
//! by number.

pub mod check_review;
pub mod checks;
pub mod checks_change;
pub mod claims_inferred;
pub mod claims_stated;
pub mod diff;
pub mod edges;
pub mod fidelity;
pub mod missing_claim;
pub mod obligations;
pub mod sources_disagree;

use crate::ports::{Included, ModelRequest, Part};
use hypertrial_contracts::{Record, RecordId, RelPath, Symbol, Text};
use hypertrial_repository::{RepositoryError, Snapshot, SymbolIndex, SymbolKind};
use serde_json::Value;
use std::collections::BTreeSet;
use std::fmt::Write as _;

/// The most output tokens one stage call may produce. The model's thinking, which is not returned, counts toward this limit
/// (O99).
pub const MAX_OUTPUT_TOKENS: u32 = 8_192;

/// The ending rule of a step in a new check, in the writing request and in the review, in these same words, so that the one
/// that writes a step and the one that judges it read the same rule (O96).
pub const LEADING_STEP_RULE: &str = "A step that reads the guarantee, through its return value, its exception or an observation, states what the obligation says. Every other step states only how it ended, including the call under test when the guarantee is read elsewhere: `completes` with a `save` when a call returns (a constructor may state `returns: null` instead), `returns: null` when an assignment succeeds, or `raises` when it raises. A `raises` may name its exception on any step, even when the obligation does not name it, since a trace has no weaker form. An observation reads only the guarantee. A step belongs in the trace only when the guarantee is read at it or after it, so a refusal after the last reading is not allowed.";

/// How a repair request asks for corrections.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Repair {
    /// The whole reply is asked again: the model sends the complete corrected JSON.
    Complete,
    /// Only the refused claims are asked again. The model sends a corrected version of each claim it can fix and omits the
    /// rest. The prompt asks it to send no other claim, which the engine does not enforce. The claims stages use it, so the
    /// claims of the first reply that the repair does not mention are kept.
    RefusedClaims,
    /// The whole reply is asked again, as for `Complete`. A refusal in the repair of an item the first reply accepted drops
    /// that item, so a refusal in either reply counts. The reviews of checks use it: an approval the repair refuses is not kept.
    RefusalWins,
    /// The whole reply is asked again, as for `Complete`. A repair that is cut off at the output limit gives
    /// `Gathered::RepairCut`, and nothing of the group is kept, so the caller decides what the lost item is (O106). Sources
    /// Disagree uses it.
    Strict,
}

/// The longest reason a repair request carries, in characters. A reason may hold the model's own text, so a longer one is
/// cut. A label is never cut: it names the item the repair must correct.
const MAX_REASON_CHARS: usize = 400;

/// One stage's prompt, before the port sees it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Prompt {
    /// The stage that makes the call.
    pub stage: &'static str,
    /// The version of the prompt, such as `<stage>/<number>`.
    pub prompt_version: &'static str,
    /// The instruction text the engine writes.
    pub instruction: String,
    /// The target files and records sent, in order. Only `Included` and `Record` parts.
    pub parts: Vec<Part>,
    /// The JSON Schema the reply must match.
    pub schema: Value,
    /// How a repair request of this prompt asks for corrections.
    pub repair: Repair,
}

impl Prompt {
    /// The request the port receives: the instruction first, then the parts. `call` is the identifier the call is made
    /// under, which the port echoes.
    pub fn request(
        &self,
        call: RecordId,
    ) -> Result<ModelRequest, hypertrial_contracts::InvalidValue> {
        self.request_with(&[], call)
    }

    /// The request with one repair instruction appended. It names each refused item by its label and gives its reason, so
    /// the model can correct its reply. A whole reply refused (`reply`) names no item, so its repair asks for the complete
    /// reply again, whatever the stage's repair.
    pub fn repair_request(
        &self,
        refused: &[(String, String)],
        call: RecordId,
    ) -> Result<ModelRequest, hypertrial_contracts::InvalidValue> {
        let mode = if refused.iter().any(|(item, _)| item == "reply") {
            Repair::Complete
        } else {
            self.repair
        };
        let mut text = String::from(match mode {
            Repair::Complete | Repair::RefusalWins | Repair::Strict => {
                "Your previous reply was refused for these reasons. Reply again with the complete corrected JSON, matching the schema:\n"
            }
            Repair::RefusedClaims => {
                "Your previous reply refused these claims, each listed with its label (its subject, condition and guarantee) and the reason it was refused. Reply again with JSON only, matching the schema. Include a corrected version of each listed claim you can correct. Keep its subject, condition and guarantee unless the reason says one of them is wrong or does not match, and correct what the reason names. Omit a claim you cannot correct. Include no other claim:\n"
            }
        });
        for (item, reason) in refused {
            text.push_str("- ");
            text.push_str(&one_line(item));
            text.push_str(": ");
            text.push_str(&reason_line(reason));
            text.push('\n');
        }
        self.request_with(&[Part::Instruction(text)], call)
    }

    /// The prompt sent once more after its answer reached the output limit (O87, O99): the same prompt, with one sentence added to
    /// its instruction. The claims stages use it, for a request over one file. Its request has a key of its own, so the first request's answer is not
    /// replayed for it.
    pub fn after_cut(&self) -> Prompt {
        let mut prompt = self.clone();
        prompt.instruction.push_str(AFTER_CUT);
        prompt
    }

    fn request_with(
        &self,
        extra: &[Part],
        call: RecordId,
    ) -> Result<ModelRequest, hypertrial_contracts::InvalidValue> {
        let mut parts = vec![Part::Instruction(self.instruction.clone())];
        parts.extend(self.parts.iter().cloned());
        parts.extend(extra.iter().cloned());
        Ok(ModelRequest {
            call,
            stage: Text::new(self.stage)?,
            prompt_version: Text::new(self.prompt_version)?,
            parts,
            schema: self.schema.clone(),
            max_output_tokens: MAX_OUTPUT_TOKENS,
        })
    }
}

/// The sentence added to a claims prompt that is asked again after its answer reached the output limit (O87, O99).
const AFTER_CUT: &str = "\nYour previous answer was cut off at the output limit before it ended, so reply with at most 15 claims, the most important first.\n";

/// Text as one line of a repair request: newlines escaped.
fn one_line(text: &str) -> String {
    text.chars()
        .flat_map(|ch| match ch {
            '\n' => vec!['\\', 'n'],
            '\r' => vec!['\\', 'r'],
            other => vec![other],
        })
        .collect()
}

/// A reason as one line of a repair request: one line, cut to `MAX_REASON_CHARS` characters.
fn reason_line(reason: &str) -> String {
    let escaped = one_line(reason);
    if escaped.chars().count() <= MAX_REASON_CHARS {
        return escaped;
    }
    let cut: String = escaped.chars().take(MAX_REASON_CHARS).collect();
    format!("{cut}...")
}

/// A prompt could not be built: a file could not be read from the snapshot, or a record could not be encoded.
#[derive(Debug)]
pub enum PromptError {
    /// The snapshot refused the file.
    Repository(RepositoryError),
    /// A record could not be encoded as canonical JSON.
    Encode(serde_json::Error),
}

impl From<RepositoryError> for PromptError {
    fn from(error: RepositoryError) -> Self {
        Self::Repository(error)
    }
}

impl From<serde_json::Error> for PromptError {
    fn from(error: serde_json::Error) -> Self {
        Self::Encode(error)
    }
}

/// A target file as the model sees it: its text, exactly as the snapshot returned it. The bytes sent are the bytes read,
/// so a citation's lines are counted from the first line of the file.
pub fn included(snapshot: &Snapshot, path: &RelPath) -> Result<Part, PromptError> {
    let source = snapshot.read_source(path.as_str(), None)?;
    Ok(Part::Included(Included::from_source(&source)))
}

/// A record as the part the port sends: its identifier and its canonical JSON.
pub fn record_part(record: &Record) -> Result<Part, PromptError> {
    let bytes = record.canonical_bytes()?;
    Ok(Part::Record {
        id: record.id().clone(),
        json: String::from_utf8_lossy(&bytes).into_owned(),
    })
}

/// The symbols a claim may be about, one per line: the qualified name, its kind, and the file and lines that define it.
/// Only classes, functions and methods of `package` are listed, and only those defined in `scope` when it is given, and only
/// those in `only` when it is given. A module is not a subject, so it is not listed.
pub fn symbol_list(
    index: &SymbolIndex,
    package: &str,
    scope: Option<&RelPath>,
    only: Option<&BTreeSet<Symbol>>,
) -> String {
    let mut out = String::new();
    let inside = format!("{package}.");
    for definition in index.definitions() {
        if definition.kind == SymbolKind::Module
            || !definition.symbol.as_str().starts_with(&inside)
            || scope.is_some_and(|file| &definition.path != file)
            || only.is_some_and(|symbols| !symbols.contains(&definition.symbol))
        {
            continue;
        }
        out.push_str(&format!(
            "- {} ({}, {}:{}-{})\n",
            definition.symbol,
            kind_name(definition.kind),
            definition.path,
            definition.lines.start(),
            definition.lines.end()
        ));
    }
    out
}

/// A numbered list of items, one per line, starting at 1.
pub fn numbered_items(items: &[String]) -> String {
    let mut out = String::new();
    for (index, item) in items.iter().enumerate() {
        let _ = writeln!(out, "{}. {item}", index + 1);
    }
    out
}

/// The name of a symbol's kind, as the symbol list shows it.
fn kind_name(kind: hypertrial_repository::SymbolKind) -> &'static str {
    use hypertrial_repository::SymbolKind;
    match kind {
        SymbolKind::Module => "module",
        SymbolKind::Class => "class",
        SymbolKind::Function => "function",
        SymbolKind::Method => "method",
        _ => "symbol",
    }
}

/// The reply schema of every stage that has one, by the name of its module. A test in the CLI crate sends each of them
/// through the OpenAI provider's strict check, and a test here checks that no module with a schema is left out.
pub fn all_schemas() -> Vec<(&'static str, Value)> {
    vec![
        ("check_review", check_review::schema()),
        ("checks", checks::schema()),
        ("checks_change", checks_change::schema()),
        ("claims_inferred", claims_inferred::schema()),
        ("claims_stated", claims_stated::schema()),
        ("edges", edges::schema()),
        ("fidelity", fidelity::schema()),
        ("missing_claim", missing_claim::schema()),
        ("obligations", obligations::schema()),
        ("sources_disagree", sources_disagree::schema()),
    ]
}

#[cfg(test)]
mod tests {
    use super::{
        MAX_REASON_CHARS, check_review, checks, checks_change, claims_inferred, claims_stated,
        edges, fidelity, missing_claim, obligations, one_line, reason_line, sources_disagree,
        symbol_list,
    };
    use serde_json::Value;

    /// Every module that defines a `schema` is listed by `all_schemas`, and nothing else is.
    #[test]
    fn all_schemas_lists_every_module_that_defines_a_schema() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/prompt");
        let mut defined = std::collections::BTreeSet::new();
        for entry in std::fs::read_dir(&dir).expect("the prompt directory") {
            let path = entry.expect("an entry").path();
            // The module root is skipped: this file holds the text the test looks for.
            let stage_module = path.file_name().is_some_and(|name| name != "mod.rs");
            if stage_module && path.extension().is_some_and(|extension| extension == "rs") {
                let text = std::fs::read_to_string(&path).expect("a module");
                if text.contains("pub fn schema(") {
                    defined.insert(
                        path.file_stem()
                            .expect("a name")
                            .to_string_lossy()
                            .into_owned(),
                    );
                }
            }
        }
        let listed: std::collections::BTreeSet<String> = super::all_schemas()
            .into_iter()
            .map(|(name, _)| name.to_owned())
            .collect();
        assert_eq!(listed, defined);
    }

    /// The bounds that would make the gateway refuse a whole reply. The engine refuses an out-of-bound item itself (O86).
    const BOUNDS: [&str; 6] = [
        "minItems",
        "maxItems",
        "minimum",
        "maximum",
        "minLength",
        "maxLength",
    ];

    /// Every bound a schema holds, at any depth. A schema's property names are not keywords, and none of ours is a bound.
    fn bounds_in(schema: &Value, found: &mut Vec<String>) {
        match schema {
            Value::Object(map) => {
                for (key, value) in map {
                    if BOUNDS.contains(&key.as_str()) {
                        found.push(key.clone());
                    }
                    bounds_in(value, found);
                }
            }
            Value::Array(items) => items.iter().for_each(|item| bounds_in(item, found)),
            _ => {}
        }
    }

    #[test]
    fn no_stage_schema_holds_a_bound_that_would_refuse_a_whole_reply() {
        let schemas = [
            ("checks", checks::schema()),
            ("checks-change", checks_change::schema()),
            ("check-review", check_review::schema()),
            ("obligations", obligations::schema()),
            ("edges", edges::schema()),
            ("fidelity", fidelity::schema()),
            ("claims-stated", claims_stated::schema()),
            ("claims-inferred", claims_inferred::schema()),
            ("missing-claim", missing_claim::schema()),
            ("sources-disagree", sources_disagree::schema()),
        ];
        for (stage, schema) in schemas {
            let mut found = Vec::new();
            bounds_in(&schema, &mut found);
            assert!(found.is_empty(), "the {stage} schema holds {found:?}");
        }
    }

    #[test]
    fn symbol_list_names_only_the_symbols_given() {
        let dir = tempfile::tempdir().expect("a temporary directory");
        let source = dir.path().join("source");
        for (path, text) in [
            (
                "pkg/queue.py",
                "class WaitingQueue:\n    def enqueue(self, item):\n        self.items = item\n",
            ),
            (
                "pkg/other.py",
                "def fill(values):\n    return list(values)\n",
            ),
        ] {
            let path = source.join(path);
            std::fs::create_dir_all(path.parent().expect("a parent")).expect("the directory");
            std::fs::write(path, text).expect("the file");
        }
        let snapshot =
            hypertrial_repository::Snapshot::copy_directory(&source, &dir.path().join("snapshot"))
                .expect("the snapshot");
        let index =
            hypertrial_repository::SymbolIndex::build(&snapshot, &[&hypertrial_repository::Python])
                .expect("the index");
        let only =
            std::collections::BTreeSet::from([
                hypertrial_contracts::Symbol::new("pkg.other.fill").expect("a symbol")
            ]);
        let listed = symbol_list(&index, "pkg", None, Some(&only));
        assert!(listed.contains("pkg.other.fill"), "{listed}");
        assert!(!listed.contains("WaitingQueue"), "{listed}");
        assert_eq!(symbol_list(&index, "pkg", None, None).lines().count(), 3);
    }

    #[test]
    fn a_reason_is_one_line_and_cut_and_a_label_is_kept_whole() {
        assert_eq!(one_line("a\nb\rc"), "a\\nb\\rc");
        let long = "x".repeat(MAX_REASON_CHARS * 2);
        let cut = reason_line(&long);
        assert_eq!(cut.chars().count(), MAX_REASON_CHARS + 3);
        assert!(cut.ends_with("..."));
        let label = "y".repeat(MAX_REASON_CHARS * 2);
        assert_eq!(one_line(&label), label);
    }
}
