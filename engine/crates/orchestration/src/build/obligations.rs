//! Stages S3 and S3f. S3 derives each claim's obligations from the code file that defines its subject, and holds them with
//! their `derives` edges. S3f judges every claim's obligations: only those judged `part_of_claim` are written. A claim whose
//! obligations do not cover it gets one re-derivation, and is listed if it is still not covered.

use super::call::{Checked, Keyed, ask_group};
use super::claims::{common, model};
use super::inventory::Inventory;
use super::journal::CallInfo;
use super::state::{StageOut, State};
use super::{Halt, Refusal, Run, Step};
use crate::ports::IdKind;
use crate::prompt::{fidelity, obligations as prompt_obligations};
use crate::validate::{array, exact_keys, integer, string, text};
use hypertrial_contracts::{
    Claim, ClaimRef, Derives, Obligation, ObligationRef, Record, RecordId, Statement, Symbol,
};
use serde_json::Value;

/// An obligation the model derived, validated and not yet numbered: it is part of `claim`.
#[derive(Debug, Clone)]
struct Derived {
    claim: RecordId,
    statement: Statement,
    info: CallInfo,
}

impl Keyed for Derived {
    fn key(&self) -> String {
        format!(
            "{}\u{1f}{}\u{1f}{}",
            self.claim, self.statement.condition, self.statement.guarantee
        )
    }
}

/// An obligation with its `derives` edge, both built and not yet written.
#[derive(Debug, Clone)]
struct Held {
    obligation: Record,
    derives: Record,
}

/// The judgement of one claim's obligations: a verdict for each, whether they cover the claim, and what they miss.
#[derive(Debug, Clone)]
struct Judgement {
    covered: bool,
    verdicts: Vec<&'static str>,
    missing: String,
}

impl Keyed for Judgement {
    fn key(&self) -> String {
        "judgement".to_owned()
    }
}

/// Stage S3. One call per code file that defines a claim's subject.
pub(crate) fn derive(run: &mut Run<'_>, inventory: &Inventory, state: &State) -> Step<StageOut> {
    let mut out = StageOut::default();
    let claims: Vec<&Claim> = state.claims();
    let mut derived = Vec::new();
    for file in inventory.code_files() {
        let owned: Vec<Record> = claims
            .iter()
            .filter(|claim| inventory.file_of(claim.subject()).as_ref() == Some(&file))
            .map(|claim| Record::Claim((*claim).clone()))
            .collect();
        if owned.is_empty() {
            continue;
        }
        derived.extend(ask_group(
            run,
            prompt_obligations::STAGE,
            &mut out,
            &owned,
            &|claim: &Record| format!("claim {}", claim.id()),
            &|run, group, out| {
                let numbered = numbered_claims(group);
                let prompt = prompt_obligations::prompt(inventory.snapshot, &file, group, None)?;
                run.gather(prompt_obligations::STAGE, &prompt, out, &|value, info| {
                    validate_derivations(&numbered, value, info)
                })
            },
        )?);
    }
    let held = materialise(run, derived)?;
    let count = u64::try_from(held.len()).unwrap_or(u64::MAX);
    for pair in held {
        out.held.push(pair.obligation);
        out.held.push(pair.derives);
    }
    if count > 0 {
        out.counts.insert("obligations.derived".to_owned(), count);
    }
    Ok(out)
}

/// Stage S3f. Judges each claim's obligations, re-derives once where they do not cover the claim, and writes the
/// obligations judged `part_of_claim` with their edges.
pub(crate) fn judge(run: &mut Run<'_>, inventory: &Inventory, state: &State) -> Step<StageOut> {
    judge_with(run, inventory, state, Refusal::Build)
}

/// The fidelity judgement of every claim. In a step (`Refusal::Step`), a reply refused as a whole leaves only its claim
/// uncovered: nothing of that claim is written, the claim is counted under `fill.malformed.<stage>`, and the others are
/// judged (O97). In a build, the refusal ends the stage (O86).
pub(crate) fn judge_with(
    run: &mut Run<'_>,
    inventory: &Inventory,
    state: &State,
    refusal: Refusal,
) -> Step<StageOut> {
    let mut out = StageOut::default();
    for claim in state.claims() {
        let (written, held) = (out.written.len(), out.held.len());
        match judge_one(run, inventory, state, claim, &mut out) {
            Ok(()) => {}
            Err(Halt::Malformed { stage, .. }) if refusal == Refusal::Step => {
                out.written.truncate(written);
                out.held.truncate(held);
                out.count(&format!("fill.malformed.{stage}"), 1);
                out.uncovered.push(claim.common.id.to_string());
            }
            Err(halt) => return Err(halt),
        }
    }
    Ok(out)
}

/// The judgement of one claim: its held obligations are kept as the reply says, or derived again when it is not covered.
fn judge_one(
    run: &mut Run<'_>,
    inventory: &Inventory,
    state: &State,
    claim: &Claim,
    out: &mut StageOut,
) -> Step<()> {
    let mut held = held_for(state, &claim.common.id);
    let mut outcome = judge_claim(run, claim, &held, out)?;
    // Obligations judged in the first round and not kept are dropped, even when the re-derivation replaces them.
    let mut dropped = 0;
    if !is_covered(&outcome) {
        dropped += held.len() - kept(&outcome).len();
        let missing = match &outcome {
            Some(judgement) => judgement.missing.clone(),
            None => "the fidelity reply was refused".to_owned(),
        };
        held = rederive(run, inventory, claim, &missing, out)?;
        outcome = judge_claim(run, claim, &held, out)?;
    }
    if outcome.is_none() {
        out.count("fidelity.malformed", 1);
    }
    let keep = kept(&outcome);
    dropped += held.len() - keep.len();
    for index in keep {
        let pair = &held[index];
        out.written.push(pair.obligation.clone());
        out.written.push(pair.derives.clone());
    }
    if dropped > 0 {
        out.count(
            "obligations.dropped",
            u64::try_from(dropped).unwrap_or(u64::MAX),
        );
    }
    if !is_covered(&outcome) {
        out.uncovered.push(claim.common.id.to_string());
    }
    Ok(())
}

/// The positions of the obligations judged `part_of_claim`.
fn kept(outcome: &Option<Judgement>) -> Vec<usize> {
    match outcome {
        Some(judgement) => judgement
            .verdicts
            .iter()
            .enumerate()
            .filter(|(_, verdict)| **verdict == "part_of_claim")
            .map(|(index, _)| index)
            .collect(),
        None => Vec::new(),
    }
}

/// A claim is covered only when the reply says so and at least one of its obligations is kept as `part_of_claim`. A claim
/// left with no obligation is not covered, whatever the model says.
fn is_covered(outcome: &Option<Judgement>) -> bool {
    match outcome {
        Some(judgement) => judgement.covered && judgement.verdicts.contains(&"part_of_claim"),
        None => false,
    }
}

fn numbered_claims(records: &[Record]) -> Vec<(RecordId, Symbol)> {
    records
        .iter()
        .filter_map(|record| match record {
            Record::Claim(claim) => Some((claim.common.id.clone(), claim.subject().clone())),
            _ => None,
        })
        .collect()
}

/// The shape of a derivation reply: a list of obligations, each naming a claim by number.
fn validate_derivations(
    numbered: &[(RecordId, Symbol)],
    value: &Value,
    info: &CallInfo,
) -> Checked<Derived> {
    let object = value.as_object().ok_or("the reply is not a JSON object")?;
    exact_keys(object, &["obligations"], "the reply")?;
    let obligations = array(object, "obligations")?;
    Ok(obligations
        .iter()
        .enumerate()
        .map(|(index, item)| {
            (
                format!("obligations[{index}]"),
                check_derivation(numbered, item, info),
            )
        })
        .collect())
}

fn check_derivation(
    numbered: &[(RecordId, Symbol)],
    value: &Value,
    info: &CallInfo,
) -> Result<Derived, String> {
    let object = value.as_object().ok_or("the obligation is not an object")?;
    exact_keys(
        object,
        &["claim", "subject", "condition", "guarantee"],
        "the obligation",
    )?;
    let number = integer(object, "claim")?;
    let (claim, claim_subject) = usize::try_from(number)
        .ok()
        .and_then(|number| number.checked_sub(1))
        .and_then(|index| numbered.get(index))
        .ok_or_else(|| format!("claim {number} is not in the list"))?;
    let subject = Symbol::new(string(object, "subject")?)
        .map_err(|error| format!("the subject is not a symbol: {error}"))?;
    if &subject != claim_subject {
        return Err(format!(
            "the subject {subject} is not the claim's subject {claim_subject}"
        ));
    }
    Ok(Derived {
        claim: claim.clone(),
        statement: Statement {
            subject,
            condition: text(string(object, "condition")?)?,
            guarantee: text(string(object, "guarantee")?)?,
        },
        info: info.clone(),
    })
}

/// Allocates identifiers for the derived obligations, in sorted order, and builds each obligation and its edge.
fn materialise(run: &mut Run<'_>, mut derived: Vec<Derived>) -> Step<Vec<Held>> {
    derived.sort_by_key(|item| item.key());
    derived.dedup_by(|a, b| a.key() == b.key());
    let revision = run.revision.clone();
    let mut held = Vec::with_capacity(derived.len());
    for item in derived {
        let id = run.store.allocate_id(IdKind::Obligation)?;
        let provenance = model(&item.info);
        let obligation = Obligation::new(
            common(id.clone(), &revision, provenance.clone()),
            item.statement.clone(),
        );
        let edge = Derives {
            common: common(
                RecordId::new(&format!("derives-{}-{}", item.claim, id))?,
                &revision,
                provenance,
            ),
            from: ClaimRef::new(item.claim.clone()),
            to: ObligationRef::new(id),
        };
        held.push(Held {
            obligation: Record::Obligation(obligation),
            derives: Record::Derives(edge),
        });
    }
    Ok(held)
}

/// The obligations of `claim` the state holds, in identifier order.
fn held_for(state: &State, claim: &RecordId) -> Vec<Held> {
    let mut pairs = Vec::new();
    for record in &state.held {
        let Record::Derives(edge) = record else {
            continue;
        };
        if edge.from.id() != claim {
            continue;
        }
        let found = state.held.iter().find(
            |candidate| matches!(candidate, Record::Obligation(o) if o.common.id == *edge.to.id()),
        );
        if let Some(obligation) = found {
            pairs.push((
                obligation.id().clone(),
                Held {
                    obligation: obligation.clone(),
                    derives: record.clone(),
                },
            ));
        }
    }
    pairs.sort_by(|a, b| a.0.cmp(&b.0));
    pairs.into_iter().map(|(_, pair)| pair).collect()
}

/// Asks the fidelity question about one claim. `None` when the call did not complete.
fn judge_claim(
    run: &mut Run<'_>,
    claim: &Claim,
    held: &[Held],
    out: &mut StageOut,
) -> Step<Option<Judgement>> {
    if held.is_empty() {
        return Ok(Some(Judgement {
            covered: false,
            verdicts: Vec::new(),
            missing: "no obligation was derived for it".to_owned(),
        }));
    }
    let obligations: Vec<Record> = held.iter().map(|pair| pair.obligation.clone()).collect();
    let prompt = fidelity::prompt(&Record::Claim(claim.clone()), &obligations)?;
    let count = held.len();
    let mut judgements = run
        .gather(fidelity::STAGE, &prompt, out, &|value, info| {
            validate_judgement(count, value, info)
        })?
        .items(fidelity::STAGE)?;
    Ok(judgements.pop())
}

/// The shape of a fidelity reply: one verdict per numbered obligation, and whether the claim is covered. The three fields are
/// read whole, so a field of the wrong type refuses the reply. A judgement that is wrong in its content (a number outside the
/// list, judged twice, left out, an unknown verdict, or no `missing` text for an uncovered claim) refuses the one item
/// `judgements` (O86).
fn validate_judgement(count: usize, value: &Value, _info: &CallInfo) -> Checked<Judgement> {
    let object = value.as_object().ok_or("the reply is not a JSON object")?;
    exact_keys(
        object,
        &["judgements", "claim_covered", "missing"],
        "the reply",
    )?;
    let covered = object
        .get("claim_covered")
        .and_then(Value::as_bool)
        .ok_or("`claim_covered` is not true or false")?;
    let missing = string(object, "missing")?.to_owned();
    let judgements = array(object, "judgements")?;
    let judgement = verdicts_of(count, judgements).and_then(|verdicts| {
        if !covered && missing.trim().is_empty() {
            return Err("the claim is not covered, but missing is empty".to_owned());
        }
        Ok(Judgement {
            covered,
            verdicts,
            missing: missing.clone(),
        })
    });
    Ok(vec![("judgements".to_owned(), judgement)])
}

/// The verdict of each obligation, from the judgements of a reply. Each obligation is judged exactly once.
fn verdicts_of(count: usize, judgements: &[Value]) -> Result<Vec<&'static str>, String> {
    let mut verdicts: Vec<Option<&'static str>> = vec![None; count];
    for item in judgements {
        let judgement = item.as_object().ok_or("a judgement is not an object")?;
        exact_keys(judgement, &["obligation", "verdict"], "a judgement")?;
        let number = usize::try_from(integer(judgement, "obligation")?)
            .map_err(|_| "an obligation number is too large".to_owned())?;
        let slot = number
            .checked_sub(1)
            .filter(|index| *index < count)
            .ok_or_else(|| format!("obligation {number} is not in the list"))?;
        let wanted = string(judgement, "verdict")?;
        let verdict: &'static str = fidelity::VERDICTS
            .iter()
            .copied()
            .find(|candidate| *candidate == wanted)
            .ok_or_else(|| format!("{wanted:?} is not a verdict"))?;
        if verdicts[slot].is_some() {
            return Err(format!("obligation {number} is judged twice"));
        }
        verdicts[slot] = Some(verdict);
    }
    verdicts
        .into_iter()
        .enumerate()
        .map(|(index, verdict)| {
            verdict.ok_or_else(|| format!("obligation {} has no judgement", index + 1))
        })
        .collect()
}

/// The one re-derivation of an uncovered claim: its obligations again, with the reason they were not enough.
fn rederive(
    run: &mut Run<'_>,
    inventory: &Inventory,
    claim: &Claim,
    missing: &str,
    out: &mut StageOut,
) -> Step<Vec<Held>> {
    let Some(file) = inventory.file_of(claim.subject()) else {
        return Ok(Vec::new());
    };
    let owned = vec![Record::Claim(claim.clone())];
    let derived = ask_group(
        run,
        prompt_obligations::STAGE,
        out,
        &owned,
        &|record: &Record| format!("claim {}", record.id()),
        &|run, group, out| {
            let numbered = numbered_claims(group);
            let prompt =
                prompt_obligations::prompt(inventory.snapshot, &file, group, Some(missing))?;
            run.gather(prompt_obligations::STAGE, &prompt, out, &|value, info| {
                validate_derivations(&numbered, value, info)
            })
        },
    )?;
    materialise(run, derived)
}
