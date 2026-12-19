//! Citations: a file, a line range and a quote. A citation is accepted only when its file is part of the target, its
//! range is at most [`MAX_CITED_LINES`] lines, its quote has at least [`MIN_QUOTE_CHARS`] characters, and the quote occurs
//! wholly inside the range, matched as whole words after whitespace is normalised. The stored span is the lines the quote
//! spans.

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
    /// The lines the quote spans, 1-based and inclusive. Always inside the range the model cited.
    pub lines: LineRange,
    /// Whether the file is code, a document or a test.
    pub role: SourceRole,
    /// The digest of the whole file, as a source record stores it.
    pub content_digest: Digest,
}

const CITATION_KEYS: [&str; 4] = ["path", "start", "end", "quote"];

/// The most lines one citation may cover. A wider range is refused, so that a quote is found in a passage.
pub const MAX_CITED_LINES: u32 = 40;
/// The fewest characters outside spaces a quote may have. Shorter quotes match too many places to show anything.
pub const MIN_QUOTE_CHARS: usize = 12;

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
    if end - start >= MAX_CITED_LINES {
        return Err(format!(
            "lines {start}-{end} of {path_text} are more than {MAX_CITED_LINES} lines"
        ));
    }
    let quote = string(object, "quote")?;
    let words: Vec<&str> = quote.split_whitespace().collect();
    let letters: usize = words.iter().map(|word| word.chars().count()).sum();
    if letters < MIN_QUOTE_CHARS {
        return Err(format!(
            "the quote has fewer than {MIN_QUOTE_CHARS} characters outside spaces"
        ));
    }
    let source = snapshot
        .read_source(path_text, Some(lines))
        .map_err(|error| error.to_string())?;
    // Words are compared whole, so a quote matches only at word boundaries, and it lies wholly inside the cited lines.
    let tokens: Vec<(u32, &str)> = source
        .text
        .lines()
        .enumerate()
        .flat_map(|(offset, line)| {
            let number = start + u32::try_from(offset).unwrap_or(u32::MAX);
            line.split_whitespace().map(move |word| (number, word))
        })
        .collect();
    let found = tokens.windows(words.len()).position(|window| {
        window
            .iter()
            .zip(&words)
            .all(|((_, token), word)| token == word)
    });
    let Some(index) = found else {
        return Err(format!(
            "the quote does not occur in {path_text} lines {start}-{end}"
        ));
    };
    // The stored span is the lines the quote spans, not the whole cited range.
    let first = tokens[index].0;
    let last = tokens[index + words.len() - 1].0;
    let span = LineRange::new(first, last)
        .map_err(|error| format!("the quote's lines of {path_text}: {error}"))?;
    Ok(Cite {
        path,
        lines: span,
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
