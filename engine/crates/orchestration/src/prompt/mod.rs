//! Prompts for the model stages. One module per stage, each with its `prompt_version`, its JSON Schema for the reply and
//! a builder. A builder returns the instruction text and the parts it sends: target files are read only through
//! [`Snapshot::read_source`], and records only as their canonical JSON.
//!
//! A prompt tells the model only what validation enforces. No prompt asks for a basis, an identifier, a status or a
//! sentence: the engine sets those. Items the model refers to are numbered in the prompt, and the reply refers to them
//! by number.

pub mod checks;
pub mod claims_inferred;
pub mod claims_stated;
pub mod edges;
pub mod fidelity;
pub mod missing_claim;
pub mod obligations;
pub mod sources_disagree;

use crate::ports::{Included, ModelRequest, Part};
use hypertrial_contracts::{Record, RecordId, RelPath, Text};
use hypertrial_repository::{RepositoryError, Snapshot, SymbolIndex, SymbolKind};
use serde_json::Value;
use std::fmt::Write as _;

/// The most output tokens one stage call may produce.
pub const MAX_OUTPUT_TOKENS: u32 = 8_192;

/// One stage's prompt, before the port sees it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Prompt {
    /// The stage that makes the call.
    pub stage: &'static str,
    /// The version of the prompt, such as `claims-stated/1`.
    pub prompt_version: &'static str,
    /// The instruction text the engine writes.
    pub instruction: String,
    /// The target files and records sent, in order. Only `Included` and `Record` parts.
    pub parts: Vec<Part>,
    /// The JSON Schema the reply must match.
    pub schema: Value,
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

    /// The request with one repair instruction appended. It names each refusal, so the model can correct its reply.
    pub fn repair_request(
        &self,
        refusals: &[String],
        call: RecordId,
    ) -> Result<ModelRequest, hypertrial_contracts::InvalidValue> {
        let mut text = String::from(
            "Your previous reply was refused for these reasons. Reply again with the complete corrected JSON, matching the schema:\n",
        );
        for reason in refusals {
            text.push_str("- ");
            text.push_str(reason);
            text.push('\n');
        }
        self.request_with(&[Part::Instruction(text)], call)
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
/// Only classes, functions and methods of `package` are listed, and only those defined in `scope` when it is given. A
/// module is not a subject, so it is not listed.
pub fn symbol_list(index: &SymbolIndex, package: &str, scope: Option<&RelPath>) -> String {
    let mut out = String::new();
    let inside = format!("{package}.");
    for definition in index.definitions() {
        if definition.kind == SymbolKind::Module
            || !definition.symbol.as_str().starts_with(&inside)
            || scope.is_some_and(|file| &definition.path != file)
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
