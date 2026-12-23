//! Stage S9: Sources Disagree. The decision crate names each pair of stated claims on one subject that cite different
//! documents or tests. One `sources-disagree/2` call is made for each pair. The model judges whether the two passages it
//! names can both hold, and each passage must be a real passage of the file its claim cites (S1's citation check). A pair
//! the model judges to disagree is listed as a suspected item that names both sources. It is never a finding: the decision
//! crate has no finding kind for it (open decision O3), and orchestration must not mint verdicts.

use super::call::Keyed;
use super::inventory::Inventory;
use super::state::{StageOut, State, Suspected};
use super::{BuildError, Halt, Run, Step};
use crate::prompt::sources_disagree;
use crate::validate::citations::{self, Cite};
use crate::validate::{exact_keys, string, text};
use hypertrial_contracts::{Network, Record, RecordId, RelPath, Source};
use hypertrial_decision::{Candidate, source_candidates_where};
use serde_json::Value;

/// A judged candidate: the two claims, the file each claim cites, and the model's reading of the two passages.
pub(crate) struct Judgement {
    claims: (RecordId, RecordId),
    paths: (RelPath, RelPath),
    disagree: bool,
    statement: String,
}

impl Keyed for Judgement {
    fn key(&self) -> String {
        format!("{}\u{1f}{}", self.claims.0, self.claims.1)
    }
}

/// Asks the model about each Sources Disagree candidate, and lists each pair it judges to disagree. `keep` chooses the pair
/// of sources a claim pair is judged by, when it has several (see `source_candidates_where`).
pub(crate) fn run(
    run: &mut Run<'_>,
    inventory: &Inventory,
    state: &State,
    keep: &dyn Fn(&Source, &Source) -> bool,
) -> Step<StageOut> {
    let mut out = StageOut::default();
    let network = Network::new(state.records.values().cloned().collect())?;
    for candidate in source_candidates_where(&network, keep) {
        let Candidate::SourcesDisagree {
            claims, sources, ..
        } = candidate
        else {
            continue;
        };
        let (Some(first), Some(second)) =
            (state.records.get(&claims.0), state.records.get(&claims.1))
        else {
            return Err(Halt::Failed(BuildError::Invariant(format!(
                "candidate claims {} and {} are not records of the network",
                claims.0, claims.1
            ))));
        };
        let (Some(Record::Source(one)), Some(Record::Source(two))) =
            (state.records.get(&sources.0), state.records.get(&sources.1))
        else {
            return Err(Halt::Failed(BuildError::Invariant(format!(
                "candidate sources {} and {} are not sources of the network",
                sources.0, sources.1
            ))));
        };
        let paths = (one.path.clone(), two.path.clone());
        // The decision crate names only pairs of sources in different files, so two passages of one file here is a fault of
        // the decision crate, not of the model.
        if paths.0 == paths.1 {
            return Err(Halt::Failed(BuildError::Invariant(format!(
                "candidate sources {} and {} are both in {}",
                sources.0, sources.1, paths.0
            ))));
        }
        let prompt =
            sources_disagree::prompt(inventory.snapshot, (first, second), (&paths.0, &paths.1))?;
        let label = format!("pair {} {}", claims.0, claims.1);
        let judged = run
            .gather(
                sources_disagree::STAGE,
                &prompt,
                &mut out,
                &|value, _info| {
                    let fields = shape(value)?;
                    let judgement = judge(inventory, &fields, &claims, &paths);
                    Ok(vec![(label.clone(), judgement)])
                },
            )?
            .items(sources_disagree::STAGE)?;
        for judgement in judged {
            if judgement.disagree {
                out.count("sources.disagree", 1);
                out.suspected.push(suspected(&judgement));
            } else {
                out.count("sources.agree", 1);
            }
        }
    }
    Ok(out)
}

/// The shape of a reply: whether the passages disagree, the question they raise, and the two passages. A fault here is a
/// fault of the whole reply, and it stops the stage after the repair.
struct Shape<'a> {
    disagree: bool,
    statement: &'a str,
    first: &'a Value,
    second: &'a Value,
}

fn shape(value: &Value) -> Result<Shape<'_>, String> {
    let object = value.as_object().ok_or("the reply is not a JSON object")?;
    exact_keys(
        object,
        &["disagree", "statement", "first", "second"],
        "the reply",
    )?;
    let disagree = object
        .get("disagree")
        .and_then(Value::as_bool)
        .ok_or("disagree is not a boolean")?;
    let statement = string(object, "statement")?;
    Ok(Shape {
        disagree,
        statement,
        first: object
            .get("first")
            .ok_or("the reply has no first passage")?,
        second: object
            .get("second")
            .ok_or("the reply has no second passage")?,
    })
}

/// The judgement of one pair. A statement the text check refuses, a passage that fails its citation check, or a passage in the
/// wrong file, refuses only this pair.
fn judge(
    inventory: &Inventory,
    fields: &Shape<'_>,
    claims: &(RecordId, RecordId),
    paths: &(RelPath, RelPath),
) -> Result<Judgement, String> {
    let statement = if fields.disagree {
        text(fields.statement)?.as_str().to_owned()
    } else {
        String::new()
    };
    passage(inventory, fields.first, "first", &paths.0)?;
    passage(inventory, fields.second, "second", &paths.1)?;
    Ok(Judgement {
        claims: claims.clone(),
        paths: paths.clone(),
        disagree: fields.disagree,
        statement,
    })
}

/// One passage of a reply, checked as a citation is, and required to lie in the file its claim cites.
fn passage(
    inventory: &Inventory,
    value: &Value,
    key: &str,
    expected: &RelPath,
) -> Result<Cite, String> {
    let cite = citations::check(inventory.snapshot, &inventory.roles, value)?;
    if &cite.path != expected {
        return Err(format!(
            "the {key} passage is in {}, not in {expected}",
            cite.path
        ));
    }
    Ok(cite)
}

/// The suspected item of a pair judged to disagree: the question, both claims, both files, and why.
fn suspected(judgement: &Judgement) -> Suspected {
    Suspected {
        question: judgement.statement.clone(),
        claims: vec![judgement.claims.0.clone(), judgement.claims.1.clone()],
        sources: vec![
            judgement.paths.0.as_str().to_owned(),
            judgement.paths.1.as_str().to_owned(),
        ],
        reasons: vec![format!(
            "the model judged the quoted passages of {} and {} to disagree",
            judgement.paths.0, judgement.paths.1
        )],
    }
}
