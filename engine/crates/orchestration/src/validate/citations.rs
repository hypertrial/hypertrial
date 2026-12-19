//! Citations: a file, a line range and a quote. A citation is accepted only when its file is part of the target, its
//! lines exist in the snapshot, and its quote occurs in those lines after whitespace is normalised.

use super::{exact_keys, integer, string};
use hypertrial_contracts::{Basis, Digest, LineRange, RelPath, SourceRole};
use hypertrial_repository::Snapshot;
use serde_json::Value;
use std::collections::BTreeMap;

/// A citation that passed every check.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cite {
    /// The cited file, relative to the target root.
    pub path: RelPath,
    /// The cited lines, 1-based and inclusive.
    pub lines: LineRange,
    /// Whether the file is code, a document or a test.
    pub role: SourceRole,
    /// The digest of the whole file, as a source record stores it.
    pub content_digest: Digest,
}

const CITATION_KEYS: [&str; 4] = ["path", "start", "end", "quote"];

/// Checks one citation object against the snapshot and the roles of its files.
pub fn check(
    snapshot: &Snapshot,
    roles: &BTreeMap<RelPath, SourceRole>,
    value: &Value,
) -> Result<Cite, String> {
    let object = value.as_object().ok_or("a citation is not an object")?;
    exact_keys(object, &CITATION_KEYS, "a citation")?;
    let path_text = string(object, "path")?;
    let path = RelPath::new(path_text)
        .map_err(|_| format!("{path_text:?} is not a normalised relative path"))?;
    let role = *roles
        .get(&path)
        .ok_or_else(|| format!("{path_text} is not a document, test or code file of the target"))?;
    let start = integer(object, "start")?;
    let end = integer(object, "end")?;
    let lines = LineRange::new(start, end)
        .map_err(|error| format!("lines {start}-{end} of {path_text}: {error}"))?;
    let quote = normalise(string(object, "quote")?);
    let source = snapshot
        .read_source(path_text, Some(lines))
        .map_err(|error| error.to_string())?;
    if quote.is_empty() || !normalise(&source.text).contains(&quote) {
        return Err(format!(
            "the quote does not occur in {path_text} lines {start}-{end}"
        ));
    }
    Ok(Cite {
        path,
        lines,
        role,
        content_digest: source.content_digest,
    })
}

/// Requires the citations of a claim to match its basis: a stated claim cites only documents and tests, and an
/// inferred claim cites only code. A mix is refused, and the model never chooses the basis.
pub fn check_basis(basis: Basis, cites: &[Cite]) -> Result<(), String> {
    let all_code = cites.iter().all(|cite| cite.role == SourceRole::Code);
    let no_code = cites.iter().all(|cite| cite.role != SourceRole::Code);
    match basis {
        Basis::Stated if no_code => Ok(()),
        Basis::Stated => Err(
            "a stated claim may cite only documents and tests, and this one cites code".to_owned(),
        ),
        Basis::Inferred if all_code => Ok(()),
        Basis::Inferred => Err(
            "an inferred claim may cite only code, and this one cites a document or a test"
                .to_owned(),
        ),
        _ => Err("the basis is not known".to_owned()),
    }
}

/// Whitespace runs become one space, and the ends are trimmed. Quotes and cited text are compared in this form.
pub fn normalise(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}
