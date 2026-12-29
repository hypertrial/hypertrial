//! Pinned, advisory review of an existing network. No model, runner or credential access.
mod case_dirs;
mod confirmation;
mod dossier;
mod explorer;
mod graph;
mod inbox;
mod journal;
mod lineage;
mod local_findings;
mod moves;
mod proof_plan;
mod replay;
mod reproduce;
mod reviewer_keys;
mod server;
#[cfg(test)]
mod summary_tests;

use case_dirs::case_dirs;
use hypertrial_contracts::{Digest, Revision};
use hypertrial_orchestration::{report::stored_report, store::Store};
use hypertrial_repository::{Repository, Snapshot};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    ffi::OsString,
    io::{self, IsTerminal, Read},
    path::PathBuf,
    process::ExitCode,
};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
pub(crate) fn schedule_policy(state: &std::path::Path) -> Result<(u32, bool)> {
    inbox::policy::timing(state)
}

const FORMAT: &str = "hypertrial-review/1";
const MAX_REQUEST: u64 = 16 * 1024;

#[derive(Clone)]
struct Scope {
    state: PathBuf,
    target: String,
    revision: Revision,
    network: Digest,
    source: PathBuf,
    repo: bool,
    claim_count: usize,
}

impl Scope {
    fn parse(args: &[OsString]) -> Result<Self> {
        let [_, state, target, revision, network, kind, source] = args else {
            return Err(
                "usage: hypertrial api|serve|owner STATE TARGET REVISION NETWORK --repo|--snapshot PATH"
                    .into(),
            );
        };
        if kind != "--repo" && kind != "--snapshot" {
            return Err("expected --repo or --snapshot".into());
        }
        let target = target.to_str().ok_or("invalid target")?;
        super::commands::valid_target(target).map_err(|e| e.message)?;
        Ok(Self {
            state: state.into(),
            target: target.into(),
            revision: Revision::new(revision.to_str().ok_or("invalid revision")?)?,
            network: Digest::from_hex(network.to_str().ok_or("invalid digest")?)?,
            source: source.into(),
            repo: kind == "--repo",
            claim_count: 0,
        })
    }
    fn pinned(&self) -> Result<Store> {
        let store = Store::open_read_only(&self.state, &self.target)?;
        if store.head(&self.revision)? != Some(self.network) {
            return Err("network pin does not match current head for this revision".into());
        }
        Ok(store)
    }
    fn revalidate(&self) -> Result<()> {
        let store = self.pinned()?;
        let tmp = tempfile::tempdir()?;
        let source = self.snapshot(&tmp.path().join("reconfirmed"))?;
        if source.digest() != store.network_manifest(&self.network)?.snapshot_digest {
            return Err("source changed during confirmation".into());
        }
        Ok(())
    }
    fn snapshot(&self, root: &std::path::Path) -> Result<Snapshot> {
        #[cfg(test)]
        summary_tests::EXPORTS.set(summary_tests::EXPORTS.get() + 1);
        if self.repo {
            Ok(Repository::open(&self.source)?.export(&self.revision, root)?)
        } else {
            Ok(Snapshot::copy_directory(&self.source, root)?)
        }
    }
    fn load(&self, store: &Store) -> Result<graph::Review> {
        Ok(self.load_with(store, |_, _, _| ())?.0)
    }

    // The exported tree lives only for this read. Never reuse it for confirmation.
    fn load_with<T>(
        &self,
        store: &Store,
        project: impl FnOnce(&graph::Review, hypertrial_contracts::Network, &Snapshot) -> T,
    ) -> Result<(graph::Review, T)> {
        let verified = store.verify();
        if !verified.ok() || verified.notices.iter().any(|n| n.path == ".lock") {
            return Err("store failed integrity verification".into());
        }
        let (network, manifest) = store.load_network(&self.revision)?;
        let tmp = tempfile::tempdir()?;
        let root = tmp.path().join("snapshot");
        let snapshot = self.snapshot(&root)?;
        if snapshot.digest() != manifest.snapshot_digest {
            return Err("source snapshot does not match the reviewed network".into());
        }
        let report: Value = serde_json::from_slice(&stored_report(store, &self.revision)?)?;
        if report["revision"] != self.revision.as_str()
            || report["network"] != self.network.to_string()
            || report["format"] != hypertrial_orchestration::report::FORMAT
        {
            return Err("stored report does not match review pins".into());
        }
        let mut review = graph::Review::read(&network, &snapshot, report, |digest| {
            store.get_log(digest).ok()
        })?;
        if !verified.notices.is_empty() {
            review.holds.insert("store_notices".into());
        }
        review.history = lineage::History::load(self, store, &network, &mut review.claims)?;
        if let Some(prev) = manifest.previous {
            let previous = store.network_manifest(&prev.network)?;
            if previous.revision != prev.revision {
                return Err("predecessor mismatch".into());
            }
            review.previous = Some(json!({"revision":prev.revision,"network":prev.network}));
            if prev.revision != self.revision && store.head(&prev.revision)? != Some(prev.network) {
                review.holds.insert("predecessor_changed".into());
            }
        }
        let data = project(&review, network, &snapshot);
        Ok((review, data))
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    format: String,
    #[serde(default)]
    claim: Option<String>,
    operation: Operation,
    #[serde(default)]
    allow_held_feedback: bool,
    #[serde(default)]
    proof_policy: Option<proof_plan::Policy>,
    #[serde(default)]
    feedback: Option<inbox::Response>,
    #[serde(default)]
    settings: Option<inbox::policy::Change>,
    #[serde(default)]
    reason: Option<String>,
    #[serde(default)]
    expected_log: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum Operation {
    UpdateSettings,
    PlanProofs,
    ReplayHistory,
    GetGuarantees,
    GetMoveCandidates,
    GetTrustGraph,
    GetEvidence,
    ChangeImpact,
    ChallengeSpecification,
    RequestRuling,
    ProposeAmendment,
    Approve,
    ApproveIntent,
    DelegateQuote,
    ApproveQuote,
    Reject,
    Revoke,
    Intended,
    Bug,
    Fix,
    NotUseful,
}

fn handle(scope: &Scope, input: &[u8], owner: Option<&str>) -> Result<Value> {
    dispatch(scope, input, owner, false)
}

pub(crate) fn preview_open(args: &[OsString]) -> Result<()> {
    server::preview(Scope::parse(args)?)
}

pub(crate) fn recorded_open() -> Result<()> {
    server::recorded()
}

pub(crate) fn preview_summary(args: &[OsString]) -> Result<Value> {
    preview_read(&Scope::parse(args)?, br#"{"format":"hypertrial-review/1","operation":"get_guarantees","allow_held_feedback":true}"#)
}

fn preview_read(scope: &Scope, input: &[u8]) -> Result<Value> {
    dispatch(scope, input, None, true)
}

fn dispatch(scope: &Scope, input: &[u8], owner: Option<&str>, preview: bool) -> Result<Value> {
    if input.len() > MAX_REQUEST as usize {
        return Err("request too large".into());
    }
    let req: Request = serde_json::from_slice(input)?;
    // Restrict even operations that accept unauthenticated agent submissions.
    if preview
        && !matches!(
            req.operation,
            GetGuarantees | GetEvidence | ChangeImpact | ReplayHistory
        )
    {
        return Err("the Python preview is read only".into());
    }
    if req.proof_policy.is_some() != (req.operation == Operation::PlanProofs) {
        return Err("proof policy must accompany only plan_proofs".into());
    }
    if req.settings.is_some() != (req.operation == Operation::UpdateSettings) {
        return Err("settings must accompany only update_settings".into());
    }
    if req.feedback.is_some() != matches!(req.operation, Operation::Fix | Operation::NotUseful) {
        return Err("a response must name one confirmed presentation".into());
    }
    if req.allow_held_feedback && req.operation != Operation::GetGuarantees {
        return Err("held feedback is a read-only review option".into());
    }
    if req.format != FORMAT {
        return Err("unsupported request format".into());
    }
    // Hold the shared store lock until the response and any journal change are complete.
    let pin = scope.pinned()?;
    let (review, local) = scope.load_with(&pin, |review, network, snapshot| {
        (!preview && req.operation == GetGuarantees).then(|| {
            local_findings::summary(scope, &pin, review, || {
                inbox::PacketContext::from_verified(network, snapshot)
            })
        })
    })?;
    let mut context = scope.clone();
    context.claim_count = review.claims.len();
    let scope = &context;
    let claim = req.claim.as_deref();
    if let Some(id) = claim
        && !review.claims.contains_key(id)
    {
        return Err("unknown claim".into());
    }
    use Operation::*;
    if matches!(
        req.operation,
        PlanProofs
            | ReplayHistory
            | GetMoveCandidates
            | GetGuarantees
            | GetTrustGraph
            | GetEvidence
            | ChangeImpact
            | ChallengeSpecification
    ) && (req.reason.is_some()
        || req.expected_log.is_some()
        || (claim.is_some()
            && matches!(
                req.operation,
                PlanProofs
                    | ReplayHistory
                    | GetMoveCandidates
                    | GetGuarantees
                    | GetTrustGraph
                    | ChallengeSpecification
            )))
    {
        return Err("unexpected read parameters".into());
    }
    let mut data = match req.operation {
        UpdateSettings => inbox::policy::update(
            scope,
            &review,
            &req,
            owner.ok_or("only the interactive owner can change settings")?,
        )?,
        PlanProofs => proof_plan::plan(
            req.proof_policy.as_ref().ok_or("missing proof policy")?,
            &review,
            scope.revision.as_str(),
            &scope.network.to_string(),
        )?,
        Fix | NotUseful => inbox::answer(
            scope,
            &review,
            &pin,
            &req,
            owner.ok_or("only the interactive owner can respond")?,
        )?,
        ReplayHistory => replay::history(scope, &pin)?,
        GetMoveCandidates => moves::compare(scope, &pin)?,
        GetGuarantees => {
            json!({"claims":review.claims,"findings":review.report["findings"],"gaps":review.report["gaps"],"unchecked":review.report["unchecked"],"missing_sources":review.report["missing_sources"],"sources_cut_off":review.report["sources_cut_off"],"suspected":review.report["suspected"],"new_checks":review.report["new_checks"],"limits":review.report["limits"],"environment":review.report["environment"],"spent_usd":review.report["spent_usd"],"previous":review.previous})
        }
        GetTrustGraph => json!({"claims":review.claims}),
        GetEvidence => review.evidence(claim.ok_or("claim is required")?),
        ChangeImpact => {
            json!({"affected":review.impact(claim.ok_or("claim is required")?),"identity":review.report["identity"]})
        }
        ChallengeSpecification => {
            json!({"search":review.report["search"],"missing_claims":review.report["missing_claims"],"gaps":review.report["gaps"]})
        }
        _ => {
            journal::record(scope, &review, &req, owner)?;
            json!({"recorded":req.operation})
        }
    };
    if preview && req.operation == GetGuarantees {
        data["explorer"] = explorer::stored(scope, &review);
    }
    if req.operation == GetGuarantees
        && let Some(observation) = review.report.get("onboarding")
    {
        // Historical observations of existing tests are separate from claim evidence.
        data["onboarding"] = observation.clone();
        if preview {
            let multi = observation.get("claims").is_some();
            let history = if multi {
                replay::observation_histories(scope, &pin)
            } else {
                replay::observation_history(scope, &pin)
            };
            match history {
                Ok(items) if review.holds.iter().all(|hold| hold == "incomplete_update") => {
                    data[if multi {
                        "observation_histories"
                    } else {
                        "observation_history"
                    }] = items
                }
                _ => data["observation_history_held"] = json!(true),
            }
        }
    }
    if req.operation == GetGuarantees && !preview {
        // Unavailable local evidence must not obscure the rest of the review.
        match local.ok_or("missing local review")? {
            Ok((items, incomplete)) => {
                data["local_findings"] = items;
                if incomplete {
                    data["local_findings_incomplete"] = json!(true);
                }
            }
            Err(_) => data["local_findings_held"] = json!(true),
        }
        // Strict clients still get an error for an invalid personal journal.
        // A local-only read can expose the review without any feedback or settings authority.
        match inbox::projection(scope, &pin, owner.is_some()) {
            Ok((feedback, settings)) => {
                data["feedback"] = feedback;
                if let Some(settings) = settings {
                    data["settings"] = settings;
                }
            }
            Err(_) if req.allow_held_feedback => data["feedback_held"] = json!(true),
            Err(error) => return Err(error),
        }
        match crate::sweep::change_timing(
            &scope.state,
            &scope.target,
            &scope.revision,
            scope.network,
        ) {
            Ok(timing) => data["timing"] = json!(timing),
            Err(_) if req.allow_held_feedback => hold_timing(&mut data),
            Err(error) => return Err(error),
        }
    }
    let log = journal::read(scope, &review.history)?;
    let annotate = |claim: &mut Value| {
        let id = claim["id"].as_str().unwrap_or_default().to_string();
        let origin = log.origin(&id);
        let delegated = log.delegation(&id);
        claim["intent_ruling"] = json!(log.intent(&id));
        claim["quote_available"] = json!(
            review.direct_quote(&id).is_some()
                && review.holds.is_empty()
                && claim["approval_ready"] == true
        );
        claim["delegation_active"] = json!(delegated.is_some());
        claim["delegated_approval"] =
            json!(origin.is_none() && delegated == Some(true) && claim["quote_available"] == true);
        let recorded = origin.is_some();
        claim["approval_origin"] = json!(origin);
        annotate_approval(claim, recorded, !review.holds.is_empty());
    };
    if let Some(claims) = data.get_mut("claims").and_then(Value::as_object_mut) {
        for c in claims.values_mut() {
            annotate(c);
        }
    }
    if matches!(req.operation, GetGuarantees | GetTrustGraph) {
        let trust = review.trust(&data["claims"]);
        if req.operation == GetTrustGraph {
            data = trust;
        } else {
            data["trust"] = trust;
        }
    }
    if let Some(c) = data.get_mut("claim") {
        annotate(c);
    }
    let mut response = json!({"format":FORMAT,"target":scope.target,"revision":scope.revision,"network":scope.network,"operation":req.operation,"data":data,"holds":review.holds,"permitted_to_block":false,"ledger":log.entries,"log":log.digest,"owner_session":owner.is_some()});
    if preview {
        response["preview"] = json!(true);
    }
    Ok(response)
}

// Do not contradict the timing hold with a current delivery credit from
// feedback. Earlier revisions and the underlying receipts remain intact.
fn hold_timing(data: &mut Value) {
    data["timing_held"] = json!(true);
    if let Some(items) = data
        .pointer_mut("/feedback/items")
        .and_then(Value::as_array_mut)
    {
        for item in items.iter_mut().filter(|item| item["current"] == true) {
            item["timing"] = Value::Null;
        }
    }
}

fn execute(args: &[OsString]) -> Result<()> {
    if args[0] == "prepare-report" {
        return inbox::export::run(args);
    }
    if args[0] == "reconcile-feedback" {
        return inbox::reconcile_feedback(args);
    }
    if args[0] == "reenable-feedback" {
        return inbox::reenable(args);
    }
    if args[0] == "suspend-review" {
        return inbox::registry::suspend(args);
    }
    if args[0] == "discover-review" {
        return inbox::registry::discover(args);
    }
    if args[0] == "present" || args[0] == "register-review" {
        return inbox::present(args);
    }
    if args[0] == "review-stage" {
        return dossier::run(args);
    }
    if args[0] == "reproduce" {
        return reproduce::run(args);
    }
    let scope = Scope::parse(args)?;

    if args[0] == "serve" {
        if !io::stdin().is_terminal() || !io::stderr().is_terminal() {
            return Err("owner review requires an interactive terminal".into());
        }
        return server::serve(scope);
    }
    if args[0] == "owner" {
        if !io::stdin().is_terminal() || !io::stderr().is_terminal() {
            return Err("personal decisions require a terminal".into());
        }
        eprintln!("Personal decision. Enter your name for attribution.");
        let mut name = String::new();
        io::stdin().read_line(&mut name)?;
        let name = name.trim();
        if name.is_empty() || name.len() > 80 || name.chars().any(char::is_control) {
            return Err("invalid owner name".into());
        }
        eprintln!("Paste one review request. The system will ask for confirmation.");
        let mut line = String::new();
        io::stdin().read_line(&mut line)?;
        println!(
            "{}",
            handle(&scope, line.as_bytes(), Some(&format!("owner/{name}")))?
        );
        return Ok(());
    }
    let mut buf = Vec::new();
    io::stdin().take(MAX_REQUEST + 1).read_to_end(&mut buf)?;
    println!("{}", handle(&scope, &buf, None)?);
    Ok(())
}
pub(super) fn run(args: &[OsString]) -> ExitCode {
    match execute(args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{}", json!({"format":FORMAT,"error":error.to_string()}));
            ExitCode::FAILURE
        }
    }
}

fn annotate_approval(claim: &mut Value, recorded: bool, hold: bool) {
    let ready = !hold
        && claim["approval_ready"] == true
        && claim["status"] == "corroborated"
        && claim["unqualified_records"]
            .as_array()
            .is_some_and(Vec::is_empty);
    claim["approval_ready"] = json!(ready);
    claim["recorded_approval"] = json!(recorded);
    claim["personal_approval"] = json!(recorded && ready);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preview_refuses_submission_and_personal_actions_before_store_access() {
        let scope = Scope::parse(&[
            "api".into(),
            "unavailable".into(),
            "preview".into(),
            "a".repeat(40).into(),
            "a".repeat(64).into(),
            "--repo".into(),
            "unavailable".into(),
        ])
        .unwrap();
        for operation in [
            "propose_amendment",
            "request_ruling",
            "approve",
            "fix",
            "update_settings",
        ] {
            let input =
                serde_json::to_vec(&json!({"format":FORMAT,"operation":operation})).unwrap();
            assert_eq!(
                preview_read(&scope, &input).unwrap_err().to_string(),
                "the Python preview is read only"
            );
        }
    }

    #[test]
    fn holds_suspend_approval_without_erasing_the_act() {
        for (recorded, hold, expected) in [
            (true, false, true),
            (true, true, false),
            (true, false, true),
            (false, true, false),
            (false, false, false),
        ] {
            let mut claim =
                json!({"status":"corroborated","approval_ready":true,"unqualified_records":[]});
            annotate_approval(&mut claim, recorded, hold);
            assert_eq!(claim["recorded_approval"], recorded);
            assert_eq!(claim["personal_approval"], expected);
        }
        let mut claim = json!({"status":"corroborated","approval_ready":true,"unqualified_records":["lost_source"]});
        annotate_approval(&mut claim, true, false);
        assert_eq!(claim["personal_approval"], false);
    }
}
