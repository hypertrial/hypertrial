//! Stages S1a and S1b: stated claims from the documents and tests, and inferred claims from each code file. Each claim
//! carries its basis from the stage that made it, never from the model. Its sources, assumptions and edges are written
//! with it.

use super::call::{Checked, Gathered, Keyed, Validate, ask_group};
use super::inventory::Inventory;
use super::journal::CallInfo;
use super::state::{Rejected, StageOut, State};
use super::{Run, Step};
use crate::ports::IdKind;
use crate::prompt::{Prompt, claims_inferred, claims_stated};
use crate::validate::citations::{self, Cite};
use crate::validate::{array, exact_keys, string, subjects, text};
use hypertrial_contracts::{
    Assumption, AssumptionRef, AssumptionStatement, Basis, Cites, Claim, ClaimRef, ClaimStatus,
    Common, Digest, LineRange, Provenance, Record, RecordId, RelPath, RestsOn, Revision, Source,
    SourceRef, SourceRole, Statement, Symbol, Text,
};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

/// A claim the model proposed, validated and not yet written.
#[derive(Debug, Clone)]
pub(crate) struct Candidate {
    basis: Basis,
    pub(crate) subject: Symbol,
    condition: Text,
    guarantee: Text,
    cites: Vec<Cite>,
    assumptions: Vec<(Text, Text)>,
    info: CallInfo,
}

impl Keyed for Candidate {
    fn key(&self) -> String {
        format!(
            "{}\u{1f}{}\u{1f}{}\u{1f}{}",
            self.basis.as_str(),
            self.subject,
            self.condition,
            self.guarantee
        )
    }
}

/// Stage S1a: the stated claims, from the documents and tests of the target. One call for all of them, split in halves
/// when its answer is cut off (O99).
pub(crate) fn stated(run: &mut Run<'_>, inventory: &Inventory, state: &State) -> Step<StageOut> {
    let mut out = StageOut::default();
    let files = inventory.document_and_test_files();
    if files.is_empty() {
        return Ok(out);
    }
    let items = ask_group(
        run,
        claims_stated::STAGE,
        &mut out,
        &files,
        &|path: &RelPath| path.as_str().to_owned(),
        &|run, group, out| {
            let prompt = claims_stated::prompt(
                inventory.snapshot,
                &inventory.index,
                &inventory.package,
                group,
            )?;
            gather_claims(
                run,
                claims_stated::STAGE,
                &prompt,
                out,
                group,
                &|value, info| validate_reply(inventory, Basis::Stated, None, value, info),
            )
        },
    )?;
    write(
        run,
        inventory,
        state,
        Basis::Stated,
        ClaimStatus::Observed,
        items,
        &mut out,
    )?;
    Ok(out)
}

/// Stage S1b: the inferred claims, one call per code file of the package. A file with no code is not sent. With `only`, the
/// claims are about those symbols alone: only the files that define one of them are sent, and a claim about another symbol
/// is left out of the reply without a refusal.
pub(crate) fn inferred(
    run: &mut Run<'_>,
    inventory: &Inventory,
    state: &State,
    only: Option<&BTreeSet<Symbol>>,
) -> Step<StageOut> {
    let mut out = StageOut::default();
    let mut items = Vec::new();
    for file in inventory.code_files() {
        if !sent_for(inventory, only, &file) {
            continue;
        }
        items.extend(ask_group(
            run,
            claims_inferred::STAGE,
            &mut out,
            std::slice::from_ref(&file),
            &|path: &RelPath| path.as_str().to_owned(),
            &|run, group, out| {
                let prompt = claims_inferred::prompt(
                    inventory.snapshot,
                    &inventory.index,
                    &inventory.package,
                    &file,
                    only,
                )?;
                gather_claims(
                    run,
                    claims_inferred::STAGE,
                    &prompt,
                    out,
                    group,
                    &|value, info| validate_reply(inventory, Basis::Inferred, only, value, info),
                )
            },
        )?);
    }
    write(
        run,
        inventory,
        state,
        Basis::Inferred,
        ClaimStatus::Observed,
        items,
        &mut out,
    )?;
    Ok(out)
}

/// Gathers the claims of one group of files, with one prompt (S1a, S1b). An answer cut off at the output limit is not split
/// here: `ask_group` splits a group of several files. A group of one file is sent once more with one sentence added, which
/// asks for at most 15 claims, the most important first (O99). That answer is kept, and its rejected list entry says that
/// claims may be missing. A second cut-off gives `Gathered::Cut`, so `ask_group` refuses the file, named by its path.
fn gather_claims(
    run: &mut Run<'_>,
    stage: &'static str,
    prompt: &Prompt,
    out: &mut StageOut,
    group: &[RelPath],
    validate: &Validate<'_, Candidate>,
) -> Step<Gathered<Candidate>> {
    let answer = run.gather(stage, prompt, out, validate)?;
    let Gathered::Cut = answer else {
        return Ok(answer);
    };
    let [file] = group else {
        return Ok(Gathered::Cut);
    };
    match run.gather(stage, &prompt.after_cut(), out, validate)? {
        Gathered::Items(items) => {
            out.rejected.push(Rejected {
                stage: stage.to_owned(),
                item: "reply".to_owned(),
                reason: format!(
                    "the answer for {} reached the output limit, so claims may be missing from it",
                    file.as_str()
                ),
                record: None,
            });
            Ok(Gathered::Items(items))
        }
        answer => Ok(answer),
    }
}

/// Whether a code file is sent to the inferred stage: every code file is, and with `only`, a file that defines one of its
/// symbols is.
fn sent_for(inventory: &Inventory, only: Option<&BTreeSet<Symbol>>, file: &RelPath) -> bool {
    only.is_none_or(|symbols| {
        symbols
            .iter()
            .any(|symbol| inventory.file_of(symbol).as_ref() == Some(file))
    })
}

/// The shape of a reply: a list of claims. With `only`, a claim about a symbol outside it is left out.
pub(crate) fn validate_reply(
    inventory: &Inventory,
    basis: Basis,
    only: Option<&BTreeSet<Symbol>>,
    value: &Value,
    info: &CallInfo,
) -> Checked<Candidate> {
    let object = value.as_object().ok_or("the reply is not a JSON object")?;
    exact_keys(object, &["claims"], "the reply")?;
    let claims = array(object, "claims")?;
    Ok(claims
        .iter()
        .enumerate()
        .map(|(index, item)| {
            (
                claim_label(item, index),
                check_item(inventory, basis, item, info),
            )
        })
        .filter(|(_, reading)| match (only, reading) {
            (Some(symbols), Ok(candidate)) => symbols.contains(&candidate.subject),
            _ => true,
        })
        .collect())
}

/// The label of one claim of a reply: its subject, condition and guarantee as a JSON array, which the repair names it by,
/// or its position when the claim has no subject, condition or guarantee text. The array keeps the three fields apart, so
/// no two claims with different fields share a label.
fn claim_label(value: &Value, index: usize) -> String {
    let fields = value.as_object().and_then(|object| {
        Some([
            object.get("subject")?.as_str()?,
            object.get("condition")?.as_str()?,
            object.get("guarantee")?.as_str()?,
        ])
    });
    match fields {
        Some(fields) => {
            serde_json::to_string(&fields).unwrap_or_else(|_| format!("claims[{index}]"))
        }
        None => format!("claims[{index}]"),
    }
}

/// One claim: its fields, its subject, its citations checked against the snapshot and the basis, and its assumptions.
fn check_item(
    inventory: &Inventory,
    basis: Basis,
    value: &Value,
    info: &CallInfo,
) -> Result<Candidate, String> {
    let object = value.as_object().ok_or("the claim is not an object")?;
    exact_keys(
        object,
        &[
            "subject",
            "condition",
            "guarantee",
            "citations",
            "assumptions",
        ],
        "the claim",
    )?;
    let subject = subjects::subject(&inventory.index, string(object, "subject")?)?;
    let condition = text(string(object, "condition")?)?;
    let guarantee = text(string(object, "guarantee")?)?;
    let citations = array(object, "citations")?;
    if citations.is_empty() {
        return Err("the claim has no citation".to_owned());
    }
    let cites = citations
        .iter()
        .map(|cite| citations::check(inventory.snapshot, &inventory.roles, cite))
        .collect::<Result<Vec<Cite>, String>>()?;
    citations::check_basis(basis, &cites)?;
    let assumptions = array(object, "assumptions")?
        .iter()
        .map(check_assumption)
        .collect::<Result<Vec<_>, String>>()?;
    Ok(Candidate {
        basis,
        subject,
        condition,
        guarantee,
        cites,
        assumptions,
        info: info.clone(),
    })
}

fn check_assumption(value: &Value) -> Result<(Text, Text), String> {
    let object = value.as_object().ok_or("an assumption is not an object")?;
    exact_keys(object, &["condition", "invalidated_when"], "an assumption")?;
    Ok((
        text(string(object, "condition")?)?,
        text(string(object, "invalidated_when")?)?,
    ))
}

/// Builds the records of the accepted candidates, each with `status`. Identifiers are allocated after validation. New
/// sources come first, in path and line order; then the claims, in the order of their candidate keys; then their
/// assumptions. A source that an earlier stage wrote is reused, not written again. Returns the claims written, in order.
pub(crate) fn write(
    run: &mut Run<'_>,
    inventory: &Inventory,
    state: &State,
    basis: Basis,
    status: ClaimStatus,
    mut candidates: Vec<Candidate>,
    out: &mut StageOut,
) -> Step<Vec<RecordId>> {
    candidates.sort_by_key(|candidate| candidate.key());
    candidates.dedup_by(|a, b| a.key() == b.key());
    let revision = inventory.revision.clone();
    let mut sources = known_sources(state, &out.written);
    let mut missing: BTreeMap<SourceKey, (RelPath, LineRange, SourceRole, Digest)> =
        BTreeMap::new();
    for candidate in &candidates {
        for cite in &candidate.cites {
            let key = source_key(&cite.path, cite.lines);
            if !sources.contains_key(&key) {
                missing.entry(key).or_insert((
                    cite.path.clone(),
                    cite.lines,
                    cite.role,
                    cite.content_digest,
                ));
            }
        }
    }
    for (key, (path, lines, role, digest)) in missing {
        let id = run.store.allocate_id(IdKind::Source)?;
        let source = Source {
            common: common(id.clone(), &revision, Provenance::Engine),
            path,
            lines,
            role,
            content_digest: digest,
        };
        out.written.push(Record::Source(source));
        sources.insert(key, id);
    }
    let mut counted = 0_u64;
    let mut written_claims = Vec::new();
    for candidate in &candidates {
        let provenance = model(&candidate.info);
        let claim_id = run.store.allocate_id(IdKind::Claim)?;
        written_claims.push(claim_id.clone());
        let statement = Statement {
            subject: candidate.subject.clone(),
            condition: candidate.condition.clone(),
            guarantee: candidate.guarantee.clone(),
        };
        let claim = Claim::new(
            common(claim_id.clone(), &revision, provenance.clone()),
            candidate.subject.clone(),
            candidate.basis,
            status,
            statement,
        )?;
        out.written.push(Record::Claim(claim));
        // A claim that cites one source twice, or two quotes that locate to the same lines, has one edge to that source.
        let mut cited: BTreeSet<RecordId> = BTreeSet::new();
        for cite in &candidate.cites {
            let source_id = sources
                .get(&source_key(&cite.path, cite.lines))
                .cloned()
                .ok_or_else(|| {
                    super::BuildError::Invariant("a citation has no source".to_owned())
                })?;
            if !cited.insert(source_id.clone()) {
                continue;
            }
            let edge = Cites {
                common: common(
                    RecordId::new(&format!("cites-{claim_id}-{source_id}"))?,
                    &revision,
                    provenance.clone(),
                ),
                from: ClaimRef::new(claim_id.clone()),
                to: SourceRef::new(source_id),
            };
            out.written.push(Record::Cites(edge));
        }
        for (condition, invalidated_when) in &candidate.assumptions {
            let assumption_id = run.store.allocate_id(IdKind::Assumption)?;
            let assumption = Assumption::new(
                common(assumption_id.clone(), &revision, provenance.clone()),
                AssumptionStatement {
                    subject: candidate.subject.clone(),
                    condition: condition.clone(),
                },
                invalidated_when.clone(),
            );
            out.written.push(Record::Assumption(assumption));
            let edge = RestsOn {
                common: common(
                    RecordId::new(&format!("rests_on-{claim_id}-{assumption_id}"))?,
                    &revision,
                    provenance.clone(),
                ),
                from: ClaimRef::new(claim_id.clone()),
                to: AssumptionRef::new(assumption_id),
            };
            out.written.push(Record::RestsOn(edge));
        }
        counted += 1;
    }
    let name = match (status, basis) {
        (ClaimStatus::Proposed, _) => "claims.proposed",
        (_, Basis::Inferred) => "claims.inferred",
        _ => "claims.stated",
    };
    if counted > 0 {
        out.counts.insert(name.to_owned(), counted);
    }
    Ok(written_claims)
}

/// A source is one file and one line range.
type SourceKey = (String, u32, u32);

fn source_key(path: &RelPath, lines: LineRange) -> SourceKey {
    (path.as_str().to_owned(), lines.start(), lines.end())
}

/// The sources the state and the stage's own output already hold, by file and line range.
fn known_sources(state: &State, written: &[Record]) -> BTreeMap<SourceKey, RecordId> {
    state
        .records
        .values()
        .chain(written)
        .filter_map(|record| match record {
            Record::Source(source) => Some((
                source_key(&source.path, source.lines),
                source.common.id.clone(),
            )),
            _ => None,
        })
        .collect()
}

/// The common fields of a record the engine writes or a model call writes.
pub(crate) fn common(id: RecordId, revision: &Revision, provenance: Provenance) -> Common {
    Common {
        id,
        revision: revision.clone(),
        provenance,
    }
}

/// The provenance of a record a model call wrote.
pub(crate) fn model(info: &CallInfo) -> Provenance {
    Provenance::Model {
        model: info.model.clone(),
        prompt_version: info.prompt_version.clone(),
        call: info.call.clone(),
        cost: info.cost,
    }
}

#[cfg(test)]
mod tests {
    use super::{gather_claims, inferred, sent_for, validate_reply};
    use crate::build::call;
    use crate::build::call::tests::reply;
    use crate::build::call::{Checked, Gathered};
    use crate::build::claims::Candidate;
    use crate::build::inventory::Inventory;
    use crate::build::journal::CallInfo;
    use crate::build::state::{StageOut, State};
    use crate::fake::{CounterNonce, FakeModel, FakeStubs};
    use crate::ports::{IdKind, ModelCallError, ModelReply, ModelRequest, Part};
    use crate::prompt::{Prompt, Repair, claims_inferred};
    use hypertrial_contracts::{Basis, Cost, RecordId, RelPath, Revision, Symbol, Text};
    use hypertrial_repository::Snapshot;
    use serde_json::{Value, json};
    use std::collections::BTreeSet;

    const QUEUE: &str = "\
class WaitingQueue:
    def enqueue(self, item):
        self.items = item
";
    const OTHER: &str = "\
def fill(values):
    return list(values)
";

    /// An inventory of a package of two code files, read as the build reads it.
    fn inventory(snapshot: &Snapshot) -> Inventory<'_> {
        let revision = Revision::new(&"a".repeat(40)).expect("a revision");
        Inventory::of(revision, snapshot, &Symbol::new("pkg").expect("a package"))
            .expect("the inventory")
    }

    fn snapshot() -> (tempfile::TempDir, Snapshot) {
        snapshot_of(OTHER)
    }

    /// A snapshot of the package with `other` as its second file.
    fn snapshot_of(other: &str) -> (tempfile::TempDir, Snapshot) {
        let dir = tempfile::tempdir().expect("a temporary directory");
        let source = dir.path().join("source");
        for (path, text) in [("pkg/queue.py", QUEUE), ("pkg/other.py", other)] {
            let path = source.join(path);
            std::fs::create_dir_all(path.parent().expect("a parent")).expect("the directory");
            std::fs::write(path, text).expect("the file");
        }
        let snapshot =
            Snapshot::copy_directory(&source, &dir.path().join("snapshot")).expect("the snapshot");
        (dir, snapshot)
    }

    fn info() -> CallInfo {
        CallInfo {
            call: RecordId::new("call-claims").expect("a call identifier"),
            model: Text::new("a-model").expect("a model"),
            cost: Cost::from_micro_dollars(5_000),
            prompt_version: Text::new("claims-inferred/2").expect("a prompt version"),
        }
    }

    /// A claim about `subject`, cited by one line of the file it is in.
    fn claim(subject: &str, path: &str, line: u32, quote: &str) -> Value {
        json!({
            "subject": subject,
            "condition": "the input is given",
            "guarantee": "the value is returned",
            "citations": [{"path": path, "start": line, "end": line, "quote": quote}],
            "assumptions": [],
        })
    }

    #[test]
    fn with_only_a_claim_about_another_symbol_is_left_out_without_a_refusal() {
        let (_dir, snapshot) = snapshot();
        let inventory = inventory(&snapshot);
        let value = json!({"claims": [
            claim("pkg.other.fill", "pkg/other.py", 2, "return list(values)"),
            claim("pkg.queue.WaitingQueue.enqueue", "pkg/queue.py", 3, "self.items = item"),
        ]});
        let only = BTreeSet::from([Symbol::new("pkg.other.fill").expect("a symbol")]);
        let kept = validate_reply(&inventory, Basis::Inferred, Some(&only), &value, &info())
            .expect("a reply that is an object");
        assert_eq!(kept.len(), 1, "{kept:?}");
        assert!(kept[0].1.is_ok(), "{kept:?}");
        let every = validate_reply(&inventory, Basis::Inferred, None, &value, &info())
            .expect("a reply that is an object");
        assert_eq!(every.len(), 2, "{every:?}");
    }

    #[test]
    fn with_only_a_file_is_sent_when_it_defines_one_of_the_symbols() {
        let (_dir, snapshot) = snapshot();
        let inventory = inventory(&snapshot);
        let queue = RelPath::new("pkg/queue.py").expect("a path");
        let other = RelPath::new("pkg/other.py").expect("a path");
        let only = BTreeSet::from([Symbol::new("pkg.other.fill").expect("a symbol")]);
        assert!(sent_for(&inventory, None, &queue));
        assert!(sent_for(&inventory, Some(&only), &other));
        assert!(!sent_for(&inventory, Some(&only), &queue));
    }

    /// Runs `inferred` with `only` over the two-file package, with the replies the model gives in order. The store and the run
    /// are the test's own.
    fn run_inferred(
        replies: Vec<Result<ModelReply, ModelCallError>>,
        only: Option<&BTreeSet<Symbol>>,
        other: &str,
    ) -> (StageOut, Vec<ModelRequest>) {
        let (_dir, store) = call::tests::store();
        let model = FakeModel::new();
        for reply in replies {
            model.script(claims_inferred::STAGE, reply);
        }
        let checks = FakeStubs::new();
        let nonces = CounterNonce::default();
        let run_id = store.allocate_id(IdKind::Run).expect("a run");
        let mut run = call::tests::open(&store, &run_id, &model, &checks, &nonces, false);
        let (_snapshot_dir, snapshot) = snapshot_of(other);
        let inventory = inventory(&snapshot);
        let out = inferred(&mut run, &inventory, &State::default(), only).expect("the stage");
        (out, model.requests())
    }

    /// The instruction text of a request: the instruction part, and the symbol list in it.
    fn request_text(request: &ModelRequest) -> String {
        request
            .parts
            .iter()
            .filter_map(|part| match part {
                Part::Instruction(text) => Some(text.as_str()),
                _ => None,
            })
            .collect()
    }

    /// With `only`, the stage sends only the file that defines one of the symbols, and lists only those symbols in its prompt (O96).
    #[test]
    fn inferred_with_only_sends_the_file_of_its_symbols_and_lists_only_them() {
        let only = BTreeSet::from([Symbol::new("pkg.other.fill").expect("a symbol")]);
        let (_out, requests) = run_inferred(vec![reply(json!({"claims": []}))], Some(&only), OTHER);
        assert_eq!(
            requests.len(),
            1,
            "only other.py defines a symbol of the set"
        );
        let text = request_text(&requests[0]);
        assert!(text.contains("pkg.other.fill"), "{text}");
        assert!(!text.contains("WaitingQueue"), "{text}");
    }

    /// With `only`, the file's prompt lists the symbols of the set and no other symbol of the same file (O96).
    #[test]
    fn inferred_with_only_lists_no_other_symbol_of_the_same_file() {
        let only = BTreeSet::from([Symbol::new("pkg.other.fill").expect("a symbol")]);
        let other =
            "def fill(values):\n    return list(values)\n\ndef drain(values):\n    return []\n";
        let (_out, requests) = run_inferred(vec![reply(json!({"claims": []}))], Some(&only), other);
        let text = request_text(&requests[0]);
        assert!(text.contains("pkg.other.fill"), "{text}");
        assert!(!text.contains("pkg.other.drain"), "{text}");
    }

    /// With `only`, a valid claim about another symbol is left out of the reply without a refusal (O96).
    #[test]
    fn inferred_with_only_leaves_out_a_valid_claim_about_another_symbol() {
        let only = BTreeSet::from([Symbol::new("pkg.other.fill").expect("a symbol")]);
        let claim_about_queue = claim(
            "pkg.queue.WaitingQueue",
            "pkg/other.py",
            1,
            "def fill(values):",
        );
        let (out, _requests) = run_inferred(
            vec![reply(json!({"claims": [claim_about_queue]}))],
            Some(&only),
            OTHER,
        );
        assert!(
            out.written.is_empty(),
            "the claim about another symbol is not written"
        );
        assert!(out.rejected.is_empty(), "and is not refused either");
    }

    /// A reply malformed in the first request and in the repair is a malformed group, not an empty answer.
    #[test]
    fn gather_claims_gives_a_malformed_group_when_the_reply_stays_malformed() {
        let (_dir, store) = call::tests::store();
        let model = FakeModel::new();
        model.script(claims_inferred::STAGE, reply(json!({"bad": true})));
        model.script(claims_inferred::STAGE, reply(json!({"bad": true})));
        let checks = FakeStubs::new();
        let nonces = CounterNonce::default();
        let run_id = store.allocate_id(IdKind::Run).expect("a run");
        let mut run = call::tests::open(&store, &run_id, &model, &checks, &nonces, true);
        let prompt = Prompt {
            stage: claims_inferred::STAGE,
            prompt_version: "claims-inferred/2",
            instruction: "List the claims.".to_owned(),
            parts: Vec::new(),
            schema: json!({"type": "object"}),
            repair: Repair::RefusedClaims,
        };
        let refuse = |_: &Value, _: &CallInfo| -> Checked<Candidate> {
            Err("the reply is not a JSON object".to_owned())
        };
        let answer = gather_claims(
            &mut run,
            claims_inferred::STAGE,
            &prompt,
            &mut StageOut::default(),
            &[],
            &refuse,
        );
        let Ok(Gathered::Malformed(_)) = answer else {
            panic!("the malformed reply is a malformed group");
        };
    }

    /// The same after a first answer cut off at the output limit: the one-file request once more is malformed too.
    #[test]
    fn gather_claims_gives_a_malformed_group_when_the_request_after_a_cut_is_malformed() {
        let (_dir, store) = call::tests::store();
        let model = FakeModel::new();
        model.script(
            claims_inferred::STAGE,
            Err(ModelCallError::Truncated {
                call: RecordId::new("call-cut").expect("a call"),
                charged: Cost::from_micro_dollars(1_000),
            }),
        );
        model.script(claims_inferred::STAGE, reply(json!({"bad": true})));
        model.script(claims_inferred::STAGE, reply(json!({"bad": true})));
        let checks = FakeStubs::new();
        let nonces = CounterNonce::default();
        let run_id = store.allocate_id(IdKind::Run).expect("a run");
        let mut run = call::tests::open(&store, &run_id, &model, &checks, &nonces, true);
        let prompt = Prompt {
            stage: claims_inferred::STAGE,
            prompt_version: "claims-inferred/2",
            instruction: "List the claims.".to_owned(),
            parts: Vec::new(),
            schema: json!({"type": "object"}),
            repair: Repair::RefusedClaims,
        };
        let refuse = |_: &Value, _: &CallInfo| -> Checked<Candidate> {
            Err("the reply is not a JSON object".to_owned())
        };
        let file = [RelPath::new("pkg/other.py").expect("a path")];
        let answer = gather_claims(
            &mut run,
            claims_inferred::STAGE,
            &prompt,
            &mut StageOut::default(),
            &file,
            &refuse,
        );
        let Ok(Gathered::Malformed(_)) = answer else {
            panic!("the malformed request after the cut is a malformed group");
        };
    }
}
