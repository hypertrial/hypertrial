//! Stage S9: Sources Disagree. The decision crate names each pair of stated claims on one subject that cite different
//! documents or tests. One `sources-disagree/2` call is made for each pair. The model judges whether the two passages it
//! names can both hold, and each passage must be a real passage of the file its claim cites (S1's citation check). A pair
//! the model judges to disagree is listed as a suspected item that names both sources. It is never a finding: the decision
//! crate has no finding kind for it (open decision O3), and orchestration must not mint verdicts.

use super::call::{Checked, Gathered, Keyed, Validate};
use super::inventory::Inventory;
use super::journal::CallInfo;
use super::state::{CutOffPair, StageOut, State, Suspected};
use super::{BuildError, Halt, Refusal, Run, Step};
use crate::prompt::{Prompt, sources_disagree};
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

/// What the pairs of Sources Disagree gave: the output of the stage, the pairs judged and not judged, and, after a stop, the
/// stop with the pairs it left unjudged.
pub(crate) struct Pairs {
    /// The disagreements and the counts of the stage. Its `sources_cut_off` lists the pairs lost to answers cut off (O106).
    pub(crate) out: StageOut,
    /// The pairs whose judgement was kept.
    pub(crate) judged: usize,
    /// The pairs whose reply was refused as a whole or in its content, so they were not judged. A pair lost to a cut-off answer
    /// is in `out.sources_cut_off` instead.
    pub(crate) not_judged: usize,
    /// The pairs a stop left unjudged, the stopped one included. A stop at the cut-off limit names its last pair as lost, so that
    /// pair is not counted here.
    pub(crate) left: usize,
    /// The stage that was running and the reason, when a stop ended the loop.
    pub(crate) stopped: Option<(String, String)>,
}

/// Asks the model about each Sources Disagree candidate, and lists each pair it judges to disagree. `keep` chooses the pair
/// of sources a claim pair is judged by, when it has several (see `source_candidates_where`).
pub(crate) fn run(
    run: &mut Run<'_>,
    inventory: &Inventory,
    state: &State,
    keep: &dyn Fn(&Source, &Source) -> bool,
) -> Step<StageOut> {
    Ok(pairs(run, inventory, state, keep, Refusal::Build)?.out)
}

/// How many pairs a stage may lose to answers cut off at the output limit before it stops (O106): three, or a twentieth of its
/// pairs rounded up if that is more, and never more than the pairs it has, so that a stage of fewer pairs stops once all are lost.
pub(crate) fn cut_off_limit(pairs: usize) -> usize {
    pairs.div_ceil(20).max(3).min(pairs)
}

/// The pairs of the stage, in the order the candidates give them. See [`Refusal`]. A pair whose answer is cut off is asked once
/// more with a sentence added (O106). A pair whose answer is cut off again, or whose repair is, is lost: it is listed in
/// `out.sources_cut_off`, and the next pair is asked. When the lost pairs reach [`cut_off_limit`], the stage stops. A build
/// then voids the requests of the lost pairs, so a resume asks them again.
pub(crate) fn pairs(
    run: &mut Run<'_>,
    inventory: &Inventory,
    state: &State,
    keep: &dyn Fn(&Source, &Source) -> bool,
    refusal: Refusal,
) -> Step<Pairs> {
    let mut found = Pairs {
        out: StageOut::default(),
        judged: 0,
        not_judged: 0,
        left: 0,
        stopped: None,
    };
    let network = Network::new(state.records.values().cloned().collect())?;
    let candidates: Vec<Candidate> = source_candidates_where(&network, keep);
    let total = candidates.len();
    let limit = cut_off_limit(total);
    // The keys of the requests of every pair lost so far: a build voids them when it stops at the limit (O106).
    let mut lost_keys: Vec<String> = Vec::new();
    for (index, candidate) in candidates.into_iter().enumerate() {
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
        let validate = |value: &Value, _info: &CallInfo| -> Checked<Judgement> {
            let fields = shape(value)?;
            let judgement = judge(inventory, &fields, &claims, &paths);
            Ok(vec![(label.clone(), judgement)])
        };
        let mut keys: Vec<String> = Vec::new();
        let gathered = match ask_pair(run, &prompt, &mut found.out, &validate, &mut keys) {
            Ok(gathered) => gathered,
            Err(Halt::Stop { stage, reason }) if refusal == Refusal::Step => {
                found.left = total - index;
                found.stopped = Some((stage.to_owned(), reason));
                break;
            }
            Err(halt) => return Err(halt),
        };
        let judged = match gathered {
            // Both replies were refused in their content, so no item is kept: the pair is not judged (O97).
            Gathered::Items(items) if items.is_empty() && refusal == Refusal::Step => {
                found.not_judged += 1;
                continue;
            }
            Gathered::Items(items) => items,
            // Lost to answers cut off at the output limit (O106): listed with its claims and files. It is never an agreement.
            Gathered::Cut | Gathered::RepairCut => {
                found.out.sources_cut_off.push(CutOffPair {
                    claims: vec![claims.0.clone(), claims.1.clone()],
                    sources: vec![paths.0.as_str().to_owned(), paths.1.as_str().to_owned()],
                });
                lost_keys.extend(keys);
                let lost = found.out.sources_cut_off.len();
                if lost < limit {
                    continue;
                }
                let reason = format!("pairs lost to answers cut off at the output limit: {lost}");
                if refusal == Refusal::Build {
                    run.void_keys(&lost_keys)?;
                    return Err(Halt::Stop {
                        stage: sources_disagree::STAGE,
                        reason,
                    });
                }
                found.left = total - index - 1;
                found.stopped = Some((sources_disagree::STAGE.to_owned(), reason));
                break;
            }
            Gathered::Malformed(_) if refusal == Refusal::Step => {
                found.not_judged += 1;
                continue;
            }
            other => other.items(sources_disagree::STAGE)?,
        };
        for judgement in judged {
            found.judged += 1;
            if judgement.disagree {
                found.out.count("sources.disagree", 1);
                found.out.suspected.push(suspected(&judgement));
            } else {
                found.out.count("sources.agree", 1);
            }
        }
    }
    Ok(found)
}

/// The judgement of one pair from its first request. A request cut off at the output limit is asked once more, with the
/// sentence of O106 added, and that answer is the pair's. The keys of the requests sent are pushed onto `keys`.
fn ask_pair(
    run: &mut Run<'_>,
    prompt: &Prompt,
    out: &mut StageOut,
    validate: &Validate<'_, Judgement>,
    keys: &mut Vec<String>,
) -> Step<Gathered<Judgement>> {
    let mut first = Vec::new();
    let answer = run.gather_sent(sources_disagree::STAGE, prompt, out, validate, &mut first)?;
    keys.extend(first);
    let Gathered::Cut = answer else {
        return Ok(answer);
    };
    let mut second = Vec::new();
    let again = sources_disagree::after_cut(prompt);
    let answer = run.gather_sent(sources_disagree::STAGE, &again, out, validate, &mut second)?;
    keys.extend(second);
    Ok(answer)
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

#[cfg(test)]
mod tests {
    use super::{cut_off_limit, run};
    use crate::build::call::tests::{open, store};
    use crate::build::inventory::Inventory;
    use crate::build::state::State;
    use crate::fake::{CounterNonce, FakeModel, FakeStubs};
    use crate::ports::IdKind;
    use hypertrial_contracts::{Record, Revision, Symbol};
    use hypertrial_repository::Snapshot;
    use serde_json::{Value, json};

    /// The waiting-queue fixture, with a second claim that cites a second spec and a decision in another file. The first claim and
    /// its spec give a candidate of two sources in different files, so the candidates are not empty without a `keep`.
    fn fixture_with_a_second_pair() -> Vec<Value> {
        let mut values: Vec<Value> = serde_json::from_str(include_str!(
            "../../../contracts/tests/fixtures/waiting_queue.json"
        ))
        .expect("the fixture is a JSON array");
        let find = |values: &[Value], id: &str| -> Value {
            values
                .iter()
                .find(|value| value["id"] == id)
                .expect("a fixture record")
                .clone()
        };
        let mut spec = find(&values, "source-spec-capacity");
        spec["id"] = json!("source-spec-capacity-b");
        spec["path"] = json!("docs/spec-b.md");
        values.push(spec);
        let mut decision = find(&values, "source-spec-capacity");
        decision["id"] = json!("source-zz-decision");
        decision["path"] = json!("docs/decision.md");
        values.push(decision);
        let mut claim = find(&values, "claim-full-rejects");
        claim["id"] = json!("claim-full-rejects-b");
        values.push(claim);
        for (id, to) in [
            ("edge-full-b-cites-spec-b", "source-spec-capacity-b"),
            ("edge-full-b-cites-decision", "source-zz-decision"),
        ] {
            values.push(json!({
                "type": "cites",
                "id": id,
                "revision": "246b8b2f94f7004707a42582b1560eba41178ea7",
                "provenance": "engine",
                "from": "claim-full-rejects-b",
                "to": to
            }));
        }
        values
    }

    /// The limit of lost pairs: three, or a twentieth of the pairs rounded up if that is more, and never more than the pairs there
    /// are, so that a stage of fewer pairs stops once all are lost (O106).
    #[test]
    fn the_cut_off_limit_is_three_or_a_twentieth_of_the_pairs_and_never_more_than_them() {
        for (pairs, limit) in [(1, 1), (2, 2), (16, 3), (60, 3), (100, 5)] {
            assert_eq!(cut_off_limit(pairs), limit, "{pairs} pairs");
        }
    }

    /// A `keep` that refuses every pair gives no candidate, so the stage asks no question and writes nothing (O94). A `keep` that
    /// is ignored would send the pair of sources to the model.
    #[test]
    fn a_keep_that_refuses_every_pair_asks_nothing_and_writes_nothing() {
        let mut state = State::default();
        for value in fixture_with_a_second_pair() {
            let record = Record::from_value(&value).expect("a valid record");
            state.records.insert(record.common().id.clone(), record);
        }
        let dir = tempfile::tempdir().expect("a temporary directory");
        let source = dir.path().join("source");
        std::fs::create_dir_all(source.join("pkg")).expect("the directory");
        std::fs::write(source.join("pkg/queue.py"), "class Queue:\n    pass\n").expect("the file");
        let snapshot =
            Snapshot::copy_directory(&source, &dir.path().join("snapshot")).expect("the snapshot");
        let revision = Revision::new(&"a".repeat(40)).expect("a revision");
        let inventory = Inventory::of(revision, &snapshot, &Symbol::new("pkg").expect("a package"))
            .expect("the inventory");
        let (_store_dir, store) = store();
        let model = FakeModel::new();
        let checks = FakeStubs::new();
        let nonces = CounterNonce::default();
        let run_id = store.allocate_id(IdKind::Run).expect("a run");
        let mut ctx = open(&store, &run_id, &model, &checks, &nonces, false);
        let out = run(&mut ctx, &inventory, &state, &|_, _| false).expect("the stage");
        assert!(out.written.is_empty() && out.held.is_empty() && out.suspected.is_empty());
        assert!(model.requests().is_empty(), "no pair is asked about");
    }
}
