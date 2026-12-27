//! The ports the orchestration loops depend on. The crate owns these traits. Adapters and model implement them in their
//! own crates, so orchestration never depends on those crates and never mints a verdict.
//!
//! Two ports reach the outside world: [`CheckRunner`] runs a check, and [`ModelCalls`] calls a model. Three supply
//! values the engine must not invent itself: [`Clock`], [`NonceSource`] and [`IdSource`]. Every port has a fake in
//! the `fake` module, behind the `fake` feature.

use crate::Error;
use hypertrial_contracts::{
    Check, CheckResult, Cost, Digest, InvalidValue, LineRange, Purpose, RecordId, RelPath,
    Revision, RunOutcome, Symbol, Text,
};
use hypertrial_repository::{Snapshot, SourceText};
use std::fmt;

/// A UTC instant as `YYYY-MM-DDTHH:MM:SSZ`. Contracts has no timestamp type, so the orchestration crate defines this.
///
/// No store field holds a timestamp yet. The run manifest that will record one is a later slice.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Timestamp(String);

impl Timestamp {
    /// Checks the shape and the field ranges: four-digit year, month 1 to 12, day 1 to 31, hour up to 23, minute and
    /// second up to 59.
    pub fn new(value: &str) -> Result<Self, InvalidValue> {
        let bytes = value.as_bytes();
        let shape = bytes.len() == 20
            && [0, 1, 2, 3, 5, 6, 8, 9, 11, 12, 14, 15, 17, 18]
                .iter()
                .all(|&i| bytes[i].is_ascii_digit())
            && bytes[4] == b'-'
            && bytes[7] == b'-'
            && bytes[10] == b'T'
            && bytes[13] == b':'
            && bytes[16] == b':'
            && bytes[19] == b'Z';
        if !shape {
            return Err(InvalidValue {
                reason: "a timestamp is YYYY-MM-DDTHH:MM:SSZ",
            });
        }
        let field = |range: std::ops::Range<usize>| -> u32 {
            value[range].parse::<u32>().unwrap_or(u32::MAX)
        };
        let (month, day) = (field(5..7), field(8..10));
        let (hour, minute, second) = (field(11..13), field(14..16), field(17..19));
        let ranges = (1..=12).contains(&month)
            && (1..=31).contains(&day)
            && hour <= 23
            && minute <= 59
            && second <= 59;
        if !ranges {
            return Err(InvalidValue {
                reason: "a timestamp has a month of 1 to 12, a day of 1 to 31 and a time of day",
            });
        }
        Ok(Self(value.to_owned()))
    }

    /// The timestamp text.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for Timestamp {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// The source of the current time.
pub trait Clock {
    /// The current instant.
    fn now(&self) -> Timestamp;
}

/// The source of nonces that a check run may see. A nonce is never derived from the target.
pub trait NonceSource {
    /// A fresh nonce. Two calls never return the same value.
    fn next_nonce(&self) -> String;
}

/// The kinds that take a counter-based identifier: every record kind that is a node, and runs. Edges take identifiers
/// derived from the nodes they join, as the decision crate emits them, so they have no kind here.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum IdKind {
    /// A claim, `clm-NNNN`.
    Claim,
    /// An assumption, `asm-NNNN`.
    Assumption,
    /// A source, `src-NNNN`.
    Source,
    /// An obligation, `obl-NNNN`.
    Obligation,
    /// A check, `chk-NNNN`.
    Check,
    /// A check result, `res-NNNN`.
    Result,
    /// A run, `run-NNNN`.
    Run,
}

impl IdKind {
    /// The prefix of identifiers of this kind.
    pub const fn prefix(self) -> &'static str {
        match self {
            Self::Claim => "clm",
            Self::Assumption => "asm",
            Self::Source => "src",
            Self::Obligation => "obl",
            Self::Check => "chk",
            Self::Result => "res",
            Self::Run => "run",
        }
    }

    /// Every kind, in the order the id counter file lists them.
    pub const ALL: [IdKind; 7] = [
        IdKind::Claim,
        IdKind::Assumption,
        IdKind::Source,
        IdKind::Obligation,
        IdKind::Check,
        IdKind::Result,
        IdKind::Run,
    ];
}

/// Allocates identifiers that are never reused for the same target.
pub trait IdSource {
    /// The next identifier of `kind`. Fails when the counter cannot be persisted.
    fn allocate(&self, kind: IdKind) -> Result<RecordId, Error>;
}

/// The harness and the image that ran a check. The run manifest records them. No result is reused, so nothing else
/// depends on them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunEnvironment {
    /// The SHA-256 of the pinned harness source.
    pub harness_sha256: Digest,
    /// The identifier of the container image the harness ran in.
    pub image_id: String,
}

/// What a check run is given besides the snapshot and the check.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckInputs {
    /// The identifier the result record will take.
    pub result_id: RecordId,
    /// The revision the result is made at.
    pub revision: Revision,
    /// A nonce from a [`NonceSource`].
    pub nonce: String,
    /// The symbols the check is about, sorted: the subjects of the claims whose obligations the check discharges. A runner
    /// counts a run only when it reaches one of them, so a result that reached none of them is not evidence of the claim.
    pub subjects: Vec<Symbol>,
    /// Why the run is made (O92). A build, and a check of a revision with no base, pass `Base`. A revise at the new
    /// revision, and a check of a revision that has a base, pass `Changed`. The runner passes it on to the harness.
    pub purpose: Purpose,
}

/// What a check run produced: the result record and the log the run wrote.
///
/// The log rule: a result's `log_digest` is `Digest::of_bytes` of the stored log bytes. Those bytes are the adapter's
/// canonical log (RFC 8785 JSON). The runner's own digest, `hypertrial_runner::log_digest`, is a digest of a framed
/// encoding of the streams. It is recorded inside that log, and it is never a result's `log_digest`. See
/// [`CheckOutcome::log_matches_result`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckOutcome {
    /// The result record.
    pub result: CheckResult,
    /// The log bytes, stored as they are.
    pub log: Vec<u8>,
}

impl CheckOutcome {
    /// Whether the log is the one the result names: `Digest::of_bytes(log)` equals `result.log_digest`.
    pub fn log_matches_result(&self) -> bool {
        Digest::of_bytes(&self.log) == self.result.log_digest
    }

    /// Checks that this outcome belongs to `inputs` at the base: see [`CheckOutcome::validate_against_for`].
    pub fn validate_against(&self, inputs: &CheckInputs) -> Result<(), OutcomeMismatch> {
        self.validate_against_for(inputs, Purpose::Base)
    }

    /// Checks that this outcome belongs to `inputs`: the result's identifier is `inputs.result_id`, its revision is
    /// `inputs.revision`, and its log matches its digest. At `base` a passing or failing result also reached at least one
    /// of `inputs.subjects`, or a member of one, since a run that reached none of the check's subjects cannot judge a
    /// claim about them. At `changed` it need not (O92). Orchestration calls this on every outcome it receives.
    pub fn validate_against_for(
        &self,
        inputs: &CheckInputs,
        purpose: Purpose,
    ) -> Result<(), OutcomeMismatch> {
        let verdict = matches!(self.result.outcome, RunOutcome::Passed | RunOutcome::Failed);
        let reached = self.result.coverage.reached();
        let reason = if self.result.common.id != inputs.result_id {
            format!(
                "the result is {}, not {}",
                self.result.common.id, inputs.result_id
            )
        } else if self.result.common.revision != inputs.revision {
            format!(
                "the result is at revision {}, not {}",
                self.result.common.revision, inputs.revision
            )
        } else if verdict
            && purpose == Purpose::Base
            && !inputs
                .subjects
                .iter()
                .any(|subject| reached.iter().any(|symbol| symbol.is_within(subject)))
        {
            "the run reached none of the check's subjects".to_owned()
        } else if !self.log_matches_result() {
            "the log does not hash to the result's log_digest".to_owned()
        } else {
            return Ok(());
        };
        Err(OutcomeMismatch { reason })
    }
}

/// A check outcome that does not belong to the inputs it was run with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutcomeMismatch {
    /// What does not match, in words.
    pub reason: String,
}

impl fmt::Display for OutcomeMismatch {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "check outcome does not match its inputs: {}",
            self.reason
        )
    }
}

impl std::error::Error for OutcomeMismatch {}

/// A check did not run. The brief's rule: a check that errors has not run, so it produces no result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckRunError {
    /// Why it did not run, in words.
    pub reason: String,
    /// Whether the runner is unavailable, rather than this check having failed to run. An unavailable runner stops the build
    /// or the revision at once: nothing is recorded for the check, and a resumed build runs it again under the same
    /// identifiers.
    pub unavailable: bool,
}

impl CheckRunError {
    /// A check that did not run, for a reason of its own.
    pub fn new(reason: impl Into<String>) -> Self {
        Self {
            reason: reason.into(),
            unavailable: false,
        }
    }

    /// A runner that cannot run checks at all, so the run is a stop and not a failed check.
    pub fn unavailable(reason: impl Into<String>) -> Self {
        Self {
            reason: reason.into(),
            unavailable: true,
        }
    }
}

impl fmt::Display for CheckRunError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "check did not run: {}", self.reason)
    }
}

impl std::error::Error for CheckRunError {}

/// One of the five fixed degenerate implementations of the search for useless implementations (V2-007). The engine
/// writes each as a stub that the pinned harness applies. No model proposes one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[non_exhaustive]
pub enum StubKind {
    /// The subject does nothing.
    Empty,
    /// The subject returns a constant.
    Constant,
    /// The subject returns its input unchanged.
    Identity,
    /// The subject rejects every input.
    AlwaysReject,
    /// The subject aborts on every input.
    AlwaysAbort,
}

impl StubKind {
    /// Every kind, in the order the search runs them.
    pub const ALL: [StubKind; 5] = [
        StubKind::Empty,
        StubKind::Constant,
        StubKind::Identity,
        StubKind::AlwaysReject,
        StubKind::AlwaysAbort,
    ];

    /// The kind's name, as an implementation's name starts with it.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Empty => "empty",
            Self::Constant => "constant",
            Self::Identity => "identity",
            Self::AlwaysReject => "always_reject",
            Self::AlwaysAbort => "always_abort",
        }
    }
}

/// A stub implementation: one kind applied to one symbol of the package. Its name is `<kind>@<subject>`, and its results
/// cover only the checks of that subject.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Stub {
    /// The symbol the stub replaces.
    pub subject: Symbol,
    /// The kind of the stub.
    pub kind: StubKind,
}

impl Stub {
    /// The implementation's name, `<kind>@<subject>`.
    pub fn name(&self) -> String {
        format!("{}@{}", self.kind.name(), self.subject)
    }
}

/// What a stubbed run of a check found. It is not a check result: the stubbed run executes the check's body under the stub,
/// and reports no control or witness fact. Those come from the check's normal result at the same revision (open decision
/// O1), which the search pairs with this outcome.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StubOutcome {
    /// The body passed, and the stub was called at least once.
    Survives,
    /// The body failed, and the stub was called.
    Killed,
    /// The stub was never called.
    NotReached,
    /// The subject cannot be stubbed, for the reason given.
    NotApplicable {
        /// Why the subject cannot be stubbed.
        reason: String,
    },
}

/// Runs checks against a snapshot of the target.
pub trait CheckRunner {
    /// The harness and image this runner uses. Recorded in the run manifest.
    fn environment(&self) -> RunEnvironment;

    /// Runs `check` against `snapshot`. An `Err` means the check did not run.
    fn run_check(
        &self,
        snapshot: &Snapshot,
        check: &Check,
        inputs: &CheckInputs,
    ) -> Result<CheckOutcome, CheckRunError>;

    /// Runs the body of `check` against `snapshot` with `stub` in place of its subject, and reports what the stub saw. An
    /// `Err` means the stub did not run. A runner that applies no stubs refuses every one, so a runner opts in.
    fn run_stub(
        &self,
        snapshot: &Snapshot,
        check: &Check,
        stub: &Stub,
    ) -> Result<StubOutcome, CheckRunError> {
        let _ = (snapshot, check, stub);
        Err(CheckRunError {
            reason: format!(
                "this runner applies no stubs, so {} did not run",
                stub.name()
            ),
            unavailable: false,
        })
    }
}

/// One piece of a model request. The request text and the included files travel together, so the sent set is known.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Part {
    /// Instruction text written by the engine.
    Instruction(String),
    /// A file, or some of its lines, from the target.
    Included(Included),
    /// A record already in the network, sent as canonical JSON text.
    Record {
        /// The record's identifier.
        id: RecordId,
        /// The canonical JSON text.
        json: String,
    },
}

/// A file, or some of its lines, from the target, as it is sent to a model.
///
/// The digest of the bytes is computed when the value is built, and the fields cannot be changed afterwards. So a part
/// cannot name a path and carry bytes that do not match its digest. The bytes should come from
/// [`Snapshot::read_source`] through [`Included::from_source`], which reads the file from the pinned snapshot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Included {
    path: RelPath,
    lines: Option<LineRange>,
    bytes: Vec<u8>,
    digest: Digest,
}

impl Included {
    /// A part with `bytes` as what is sent. Its digest is the digest of `bytes`.
    pub fn new(path: RelPath, lines: Option<LineRange>, bytes: Vec<u8>) -> Self {
        let digest = Digest::of_bytes(&bytes);
        Self {
            path,
            lines,
            bytes,
            digest,
        }
    }

    /// A part built from text the snapshot returned, so the bytes sent are the bytes read.
    pub fn from_source(source: &SourceText) -> Self {
        Self::new(
            source.path.clone(),
            source.lines,
            source.text.as_bytes().to_vec(),
        )
    }

    /// The file, relative to the target root.
    pub fn path(&self) -> &RelPath {
        &self.path
    }

    /// The lines sent, or `None` for the whole file.
    pub fn lines(&self) -> Option<LineRange> {
        self.lines
    }

    /// The bytes sent.
    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }

    /// The SHA-256 of the bytes sent.
    pub fn digest(&self) -> Digest {
        self.digest
    }
}

/// A request to a model.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelRequest {
    /// The identifier of this call, `call-<run>-<n>`, minted by orchestration. The adapter passes it to the model
    /// gateway as the gateway's call id, so the gateway's transfer log and the run journal share ids. The reply and
    /// every error that reports a charge echo it.
    pub call: RecordId,
    /// The stage that makes the call, such as `claims-stated`.
    pub stage: Text,
    /// The version of the prompt the stage uses.
    pub prompt_version: Text,
    /// What is sent, in order.
    pub parts: Vec<Part>,
    /// The JSON schema the reply must match.
    pub schema: serde_json::Value,
    /// The cap on output tokens.
    pub max_output_tokens: u32,
}

/// A model's reply and what the call cost.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelReply {
    /// The reply, as JSON. It is validated by the stage, not trusted.
    pub value: serde_json::Value,
    /// The identifier of this call, echoed from [`ModelRequest::call`].
    pub call: RecordId,
    /// The model that answered.
    pub model: Text,
    /// What the call cost.
    pub cost: Cost,
}

/// A model call that did not produce a usable reply.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum ModelCallError {
    /// The call was not made because it would exceed the budget. `spent` is what had been spent before it. Nothing was
    /// sent, so the caller already has the call's identifier in its request.
    BudgetStop {
        /// The spend so far.
        spent: Cost,
    },
    /// The model refused the request. `charged` is what the refused attempt cost.
    Refused {
        /// The call the refusal answers.
        call: RecordId,
        /// The cost of the refused attempt.
        charged: Cost,
    },
    /// The call failed. `charged` is the total over its attempts. It is zero when every attempt failed before its send,
    /// such as a connection refused on each attempt, so `Failed` does not always mean a request was sent. `reason` is a
    /// fixed phrase that says what failed, with no provider text, such as that the connection was refused.
    Failed {
        /// The call that failed.
        call: RecordId,
        /// The cost of the failed attempt.
        charged: Cost,
        /// What failed, in a fixed phrase.
        reason: &'static str,
    },
    /// A transfer log failure left the charge uncertain and requires reconciliation before another request.
    Uncertain {
        /// The call whose charge is uncertain.
        call: RecordId,
        /// The gateway's reported cost, which has not been durably recorded in its transfer log.
        reported_cost: Cost,
    },
    /// The call was not sent, and nothing was charged for it. `reason` is a fixed phrase that says why, such as that its
    /// sign-in could not be read. Unlike `Failed`, it does not say the call was sent.
    NotSent {
        /// The call that was not sent.
        call: RecordId,
        /// Why it was not sent.
        reason: &'static str,
    },
    /// The answer reached the output limit before it ended, so nothing of it is usable. `charged` is what the answer cost,
    /// which is charged in full. A stage that can recover from it (O87) asks again; the others stop.
    Truncated {
        /// The call whose answer was cut off.
        call: RecordId,
        /// The cost of the cut-off answer.
        charged: Cost,
    },
}

impl fmt::Display for ModelCallError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::BudgetStop { .. } => f.write_str("stopped before the call: budget"),
            Self::Refused { .. } => f.write_str("the model refused the request"),
            Self::Failed { .. } => f.write_str("the model call failed"),
            Self::Uncertain { .. } => f.write_str("the model call's charge is uncertain"),
            Self::NotSent { .. } => f.write_str("the model call was not sent"),
            Self::Truncated { .. } => f.write_str("the model answer reached the output limit"),
        }
    }
}

impl std::error::Error for ModelCallError {}

/// The provider a run's model calls go to. A run's `run` line records it (O102), and a resume must name the same one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModelProvider {
    /// The Anthropic Messages API, which Claude models answer.
    Anthropic,
    /// The OpenAI Responses API.
    OpenAi,
}

impl ModelProvider {
    /// The provider's name, as the run line and the command line spell it.
    pub fn name(self) -> &'static str {
        match self {
            Self::Anthropic => "anthropic",
            Self::OpenAi => "openai",
        }
    }

    /// The provider named by `text`, if it is one.
    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "anthropic" => Some(Self::Anthropic),
            "openai" => Some(Self::OpenAi),
            _ => None,
        }
    }

    /// The reasoning effort the run line records: `xhigh` for OpenAI, and none for Claude, whose request carries no effort.
    pub fn effort(self) -> Option<&'static str> {
        match self {
            Self::Anthropic => None,
            Self::OpenAi => Some("xhigh"),
        }
    }
}

/// The provider, model and effort of a run's model calls (O102). The effort a call states is the provider's, unless a
/// run line recorded another: a run line's effort is null or text, and a resume must name the same one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelIdentity {
    /// The provider the calls go to.
    pub provider: ModelProvider,
    /// The model the calls ask for.
    pub model: Text,
    /// The reasoning effort of the calls, or `None` for a call with no effort.
    effort: Option<Text>,
}

impl ModelIdentity {
    /// The identity of calls to `model` at `provider`, with the provider's effort.
    pub fn new(provider: ModelProvider, model: Text) -> Self {
        let effort = provider.effort().and_then(|effort| Text::new(effort).ok());
        Self {
            provider,
            model,
            effort,
        }
    }

    /// The identity a run line records: the given effort, which may be another text or none.
    pub fn recorded(provider: ModelProvider, model: Text, effort: Option<Text>) -> Self {
        Self {
            provider,
            model,
            effort,
        }
    }

    /// The reasoning effort of the calls, as the run line records it.
    pub fn effort(&self) -> Option<&str> {
        self.effort.as_ref().map(Text::as_str)
    }

    /// The `model` field of a run line: `{"provider", "model", "effort"}`.
    pub fn to_json(&self) -> serde_json::Value {
        serde_json::json!({
            "provider": self.provider.name(),
            "model": self.model.as_str(),
            "effort": self.effort(),
        })
    }
}

impl fmt::Display for ModelIdentity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "provider {}, model {}, effort {}",
            self.provider.name(),
            self.model.as_str(),
            self.effort().unwrap_or("none")
        )
    }
}

/// Calls a model.
pub trait ModelCalls {
    /// The provider, model and effort the calls go to. A build's run line records them, and a resume must name them again.
    fn identity(&self) -> ModelIdentity;

    /// The most `request.call` may cost, computed without sending anything. An adapter returns the worst case the model
    /// crate reserves for the request, so the journal's intent and the budget agree. Orchestration does not estimate
    /// cost itself (decision D5). An `Err` means nothing was sent: [`ModelCallError::BudgetStop`] when the worst case
    /// would exceed what remains.
    fn worst_case(&self, request: &ModelRequest) -> Result<Cost, ModelCallError>;

    /// Makes one call. An `Err` says what was charged, so spend is never lost. The reply echoes `request.call`.
    fn call(&self, request: &ModelRequest) -> Result<ModelReply, ModelCallError>;
}
