//! The `ModelCalls` port, in two forms. [`LiveModels`] calls the model through the model crate's gateway. [`ReplayModels`]
//! calls nothing: it refuses every call before it is sent, so a build finishes only from the replies its run already holds.
//!
//! The mapping from the gateway's errors to the port's errors is [`map_call_error`]. It is the one place that decides how
//! much a failed call is charged. See `README.md` for the table.

use hypertrial_contracts::{Cost, RecordId, Text};
use hypertrial_model::{
    AllowRule, CallError, Completion, Credential, Gateway, Included as ModelIncluded, Message,
    OpenAiKey, Part as ModelPart, ProviderError, Request, Role,
};
use hypertrial_orchestration::ports::{
    Clock, IdKind, ModelCallError, ModelCalls, ModelIdentity, ModelReply, ModelRequest, Part,
};
use std::cell::RefCell;
use std::rc::Rc;

/// The reason for a call whose only attempt failed before any send, and whose retry the budget could not cover. Nothing
/// was sent or charged, and the reason names the budget, which is why the retry did not happen.
const BUDGET_RETRY_REASON: &str =
    "the budget could not cover a retry of a connection that failed before the send";

/// The globs of the files the build may send: documents, and Python files, wherever they are. The stage that picks the
/// files has already applied the role rules, so these only stop a path the engine did not choose.
const ALLOWED_GLOBS: [&str; 3] = ["**/*.md", "**/*.rst", "**/*.py"];

/// The allow rule for a target's transfer log: the source globs, and the records of this engine's kinds.
pub fn allow_rule() -> AllowRule {
    AllowRule::with_globs(&ALLOWED_GLOBS)
        .expect("the built-in globs are valid")
        .with_predicate(|inclusion| match inclusion {
            ModelIncluded::Record(id) => is_store_record(id),
            ModelIncluded::Path(_) => false,
        })
}

/// Whether `id` has the form of a record this engine writes: a kind's prefix, a dash, and the counter. The allow rule has
/// no store to look a record up in, so this checks the form only.
fn is_store_record(id: &RecordId) -> bool {
    IdKind::ALL.iter().any(|kind| {
        id.as_str()
            .strip_prefix(kind.prefix())
            .and_then(|rest| rest.strip_prefix('-'))
            .is_some_and(|counter| !counter.is_empty())
    })
}

/// The gateway's request for `request`, sent as `model`. The worst case and the call are both computed from this one
/// value, so the amount priced is the amount sent. A part that is not UTF-8 text is not sent: the call is `NotSent`.
pub fn to_request(
    request: &ModelRequest,
    model: &Text,
    recorded_at: &str,
) -> Result<Request, ModelCallError> {
    let mut parts = Vec::with_capacity(request.parts.len());
    for part in &request.parts {
        parts.push(match part {
            Part::Instruction(text) => ModelPart::Text(text.clone()),
            Part::Included(included) => {
                let bytes =
                    std::str::from_utf8(included.bytes()).map_err(|_| ModelCallError::NotSent {
                        call: request.call.clone(),
                        reason: "a source is not UTF-8 text",
                    })?;
                ModelPart::Source {
                    source: ModelIncluded::Path(included.path().as_str().to_owned()),
                    bytes: bytes.to_owned(),
                }
            }
            Part::Record { id, json } => ModelPart::Source {
                source: ModelIncluded::Record(id.clone()),
                bytes: json.clone(),
            },
        });
    }
    Ok(Request {
        call_id: request.call.clone(),
        model: model.clone(),
        prompt_version: request.prompt_version.clone(),
        system: String::new(),
        messages: vec![Message {
            role: Role::User,
            parts,
        }],
        schema: Some(request.schema.clone()),
        max_output_tokens: request.max_output_tokens,
        recorded_at: recorded_at.to_owned(),
    })
}

/// A refusal before the send: nothing was sent, and nothing was charged.
fn refused(call: &RecordId) -> ModelCallError {
    ModelCallError::Refused {
        call: call.clone(),
        charged: Cost::from_micro_dollars(0),
    }
}

/// The fixed phrase that says why the gateway refused a request before anything was sent, for the refusals that
/// `Gateway::worst_case` can return. A phrase holds no path, record id, price, key or request text. `None` for any other
/// error, which [`map_call_error`] maps.
fn refusal_reason(error: &CallError) -> Option<&'static str> {
    match error {
        CallError::InvalidRequest(invalid) => Some(invalid.reason()),
        CallError::NotAllowed(_) => Some("the allow rule does not permit a source of this call"),
        CallError::UnknownModel(_) => Some("the model has no price"),
        CallError::Pricing(_) => Some("the call cannot be priced"),
        CallError::Provider { attempts: 0, .. } => {
            Some("the request cannot be encoded for the provider")
        }
        _ => None,
    }
}

/// Maps a gateway error to the port's error, for the call `call`. `spent` is read only for a budget stop.
///
/// The charge is the total the gateway reports for the call. The one case the variants do not settle is `Log`, which can
/// come from the intent write (nothing sent, cost zero) or from the outcome write after a reply (sent, and charged). It
/// is mapped to `Uncertain`, so the run journal retains an unsettled intent and refuses another send. The gateway refuses every later call once a log write has failed, so nothing else is sent by
/// this process.
pub fn map_call_error(
    error: CallError,
    call: &RecordId,
    spent: impl FnOnce() -> Cost,
) -> ModelCallError {
    match error {
        CallError::OverBudget(_) => ModelCallError::BudgetStop { spent: spent() },
        CallError::InvalidRequest(_)
        | CallError::NotAllowed(_)
        | CallError::DuplicateCallId(_)
        | CallError::UnknownModel(_)
        | CallError::Pricing(_) => refused(call),
        CallError::Provider {
            attempts: 0, cost, ..
        } => ModelCallError::Refused {
            call: call.clone(),
            charged: cost,
        },
        // Production retries only failures before any bytes were sent. A zero-charge
        // final pre-send failure therefore proves that all attempts were unsent.
        CallError::Provider {
            error:
                ProviderError::Transport {
                    before_send: true,
                    message,
                },
            cost,
            ..
        } if cost.micro_dollars() == 0 => ModelCallError::NotSent {
            call: call.clone(),
            reason: message,
        },
        CallError::RetryOverBudget {
            error: ProviderError::Transport {
                before_send: true, ..
            },
            cost,
            ..
        } if cost.micro_dollars() == 0 => ModelCallError::NotSent {
            call: call.clone(),
            reason: BUDGET_RETRY_REASON,
        },
        // The only attempt was the one whose credential could not be read, so nothing was sent and nothing was charged.
        CallError::Provider {
            error: ProviderError::CredentialUnreadable { .. },
            attempts: 1,
            ..
        } => ModelCallError::NotSent {
            call: call.clone(),
            reason: "its sign-in could not be read",
        },
        // The only attempt could not open its connection before any byte was sent, so nothing was sent and nothing was
        // charged. The `attempts` guard is needed: a call with earlier attempts may have sent them, or been billed for
        // them (a rate limit is charged its worst case until its status is confirmed unbilled), and `NotSent` would drop
        // that charge. Such a call is `Failed`, with the same phrase, and its cost.
        CallError::Provider {
            error:
                ProviderError::Transport {
                    before_send: true,
                    message,
                },
            attempts: 1,
            ..
        } => ModelCallError::NotSent {
            call: call.clone(),
            reason: message,
        },
        // The retry of an only attempt that failed before any send was refused by the budget, so nothing was sent. The
        // `attempts == 1` guard is the same as above: a call with earlier attempts is `Failed`, with its charge.
        CallError::RetryOverBudget {
            error: ProviderError::Transport {
                before_send: true, ..
            },
            attempts: 1,
            ..
        } => ModelCallError::NotSent {
            call: call.clone(),
            reason: BUDGET_RETRY_REASON,
        },
        CallError::Provider {
            error:
                ProviderError::Auth { .. }
                | ProviderError::InvalidRequest {
                    status: Some(_), ..
                },
            cost,
            ..
        }
        | CallError::RetryOverBudget {
            error:
                ProviderError::Auth { .. }
                | ProviderError::InvalidRequest {
                    status: Some(_), ..
                },
            cost,
            ..
        } if cost.micro_dollars() > 0 => ModelCallError::Uncertain {
            call: call.clone(),
            reported_cost: cost,
        },
        CallError::Provider { attempts, cost, .. } if attempts > 1 => ModelCallError::Uncertain {
            call: call.clone(),
            reported_cost: cost,
        },
        CallError::Provider { error, cost, .. }
        | CallError::RetryOverBudget { error, cost, .. }
            if matches!(
                &error,
                ProviderError::Timeout
                    | ProviderError::RateLimited { .. }
                    | ProviderError::Overloaded { .. }
                    | ProviderError::Transport {
                        before_send: false,
                        ..
                    }
                    | ProviderError::Api { .. }
                    | ProviderError::SpendLimit { .. }
            ) || matches!(
                &error,
                ProviderError::Refused { usage: None, .. }
                    | ProviderError::Truncated { usage: None, .. }
                    | ProviderError::Malformed { usage: None, .. }
            ) =>
        {
            ModelCallError::Uncertain {
                call: call.clone(),
                reported_cost: cost,
            }
        }
        CallError::RetryOverBudget { cost, attempts, .. } if attempts > 1 => {
            ModelCallError::Uncertain {
                call: call.clone(),
                reported_cost: cost,
            }
        }
        CallError::RetryOverBudget { cost, .. } => ModelCallError::Failed {
            call: call.clone(),
            charged: cost,
            reason: "the budget could not cover a retry",
        },
        CallError::Provider {
            error: ProviderError::Refused { .. },
            cost,
            ..
        } => ModelCallError::Refused {
            call: call.clone(),
            charged: cost,
        },
        // The answer reached the output limit. It is charged its usage, as before, and a stage that can recover asks again (O87).
        CallError::Provider {
            error: ProviderError::Truncated { .. },
            cost,
            ..
        } => ModelCallError::Truncated {
            call: call.clone(),
            charged: cost,
        },
        CallError::Provider { error, cost, .. } => ModelCallError::Failed {
            call: call.clone(),
            charged: cost,
            reason: error.phrase(),
        },
        CallError::Log { cost, .. } => ModelCallError::Uncertain {
            call: call.clone(),
            reported_cost: cost,
        },
        CallError::BoundExceeded { actual, .. } => ModelCallError::Failed {
            call: call.clone(),
            charged: actual,
            reason: "the reply exceeded its reserved bound",
        },
    }
}

/// A call's credential failure, as the command reports it when the build stops.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CredentialFailure {
    /// The sign-in could not be read, so the last attempt was not sent. The message names the cause and holds no secret.
    Unreadable(String),
    /// The provider refused the credential with this status (HTTP 401 or 403). The attempt was sent.
    Rejected(u16),
}

impl CredentialFailure {
    /// The cause line's text. `sign_in` is true for an `ant` sign-in, and false for an API key.
    pub fn cause(&self, sign_in: bool) -> String {
        match self {
            Self::Unreadable(message) => message.clone(),
            Self::Rejected(status) => format!(
                "the API rejected the {} (status {status})",
                if sign_in { "sign-in" } else { "key" }
            ),
        }
    }
}

/// The credential failure of a failed call, if it has one. Earlier attempts of the same call may have been sent and
/// charged, for example a rate-limited attempt, so this does not require a zero charge.
pub fn credential_failure(error: &CallError) -> Option<CredentialFailure> {
    match error {
        CallError::Provider {
            error: ProviderError::CredentialUnreadable { message },
            ..
        } => Some(CredentialFailure::Unreadable(message.clone())),
        CallError::Provider {
            error: ProviderError::Auth { status, .. },
            ..
        } => Some(CredentialFailure::Rejected(*status)),
        _ => None,
    }
}

/// The port's reply for a completed call. The reply must answer `call`, carry its structured answer and name a model the
/// text can hold. Anything else is a failed call, charged what the gateway charged.
pub fn reply_of(completion: Completion, call: &RecordId) -> Result<ModelReply, ModelCallError> {
    let charged = completion.cost;
    let failed = |reason: &'static str| ModelCallError::Failed {
        call: call.clone(),
        charged,
        reason,
    };
    if &completion.call_id != call {
        return Err(failed("the reply answers another call"));
    }
    let value = completion
        .response
        .json
        .ok_or_else(|| failed("the reply has no structured answer"))?;
    let model = Text::new(&completion.response.model)
        .map_err(|_| failed("the reply names no usable model"))?;
    Ok(ModelReply {
        value,
        call: call.clone(),
        model,
        cost: charged,
    })
}

/// The credential of a live build, as its preflight reads it. A Claude credential is the Anthropic key or the `ant`
/// sign-in; an OpenAI credential is the OpenAI key (O101).
#[derive(Debug)]
pub enum LiveCredential {
    /// The Anthropic credential.
    Claude(Credential),
    /// The OpenAI key, from its own Keychain item.
    OpenAi(OpenAiKey),
}

/// The live port: the gateway, with the identity its calls carry, the clock that stamps its transfer log, and the slot
/// that holds the credential failure of the last call that had one.
pub struct LiveModels {
    gateway: Gateway,
    identity: ModelIdentity,
    clock: Box<dyn Clock>,
    sign_in_failed: Rc<RefCell<Option<CredentialFailure>>>,
}

impl LiveModels {
    /// A port over `gateway`, which sends every call to the model of `identity`. A call that fails on its credential stores
    /// that failure in `sign_in_failed`.
    pub fn new(
        gateway: Gateway,
        identity: ModelIdentity,
        clock: Box<dyn Clock>,
        sign_in_failed: Rc<RefCell<Option<CredentialFailure>>>,
    ) -> Self {
        Self {
            gateway,
            identity,
            clock,
            sign_in_failed,
        }
    }

    fn request(&self, request: &ModelRequest) -> Result<Request, ModelCallError> {
        to_request(request, &self.identity.model, self.clock.now().as_str())
    }
}

impl ModelCalls for LiveModels {
    fn identity(&self) -> ModelIdentity {
        self.identity.clone()
    }

    /// The gateway's worst case for the request. It is a budget stop when that amount is more than the budget has left.
    /// A request the gateway refuses before the send is `NotSent`, with the gateway's fixed reason for it. Nothing is
    /// sent, logged or reserved.
    fn worst_case(&self, request: &ModelRequest) -> Result<Cost, ModelCallError> {
        let built = self.request(request)?;
        let cost =
            self.gateway
                .worst_case(&built)
                .map_err(|error| match refusal_reason(&error) {
                    Some(reason) => ModelCallError::NotSent {
                        call: request.call.clone(),
                        reason,
                    },
                    None => map_call_error(error, &request.call, || self.spent()),
                })?;
        if cost.micro_dollars() > self.gateway.budget().remaining().micro_dollars() {
            return Err(ModelCallError::BudgetStop {
                spent: self.spent(),
            });
        }
        Ok(cost)
    }

    fn call(&self, request: &ModelRequest) -> Result<ModelReply, ModelCallError> {
        let built = self.request(request)?;
        match self.gateway.call(&built) {
            Ok(completion) => reply_of(completion, &request.call),
            Err(error) => {
                if let Some(failure) = credential_failure(&error) {
                    *self.sign_in_failed.borrow_mut() = Some(failure);
                }
                Err(map_call_error(error, &request.call, || self.spent()))
            }
        }
    }
}

impl LiveModels {
    fn spent(&self) -> Cost {
        self.gateway.budget().spent()
    }
}

/// The replay port. It makes no call, reads no key and opens no network connection. Each request is refused before it is
/// sent, so a build that needs a model call stops, and a build whose replies are all in its run index finishes. It states
/// the identity the run would call with, so a replay run records the same provider, model and effort.
pub struct ReplayModels {
    identity: ModelIdentity,
}

impl ReplayModels {
    /// A replay port that states `identity`.
    pub fn new(identity: ModelIdentity) -> Self {
        Self { identity }
    }
}

impl ModelCalls for ReplayModels {
    fn identity(&self) -> ModelIdentity {
        self.identity.clone()
    }

    fn worst_case(&self, request: &ModelRequest) -> Result<Cost, ModelCallError> {
        Err(refused(&request.call))
    }

    fn call(&self, request: &ModelRequest) -> Result<ModelReply, ModelCallError> {
        Err(refused(&request.call))
    }
}

#[cfg(test)]
mod tests {
    use super::{
        BUDGET_RETRY_REASON, CredentialFailure, LiveModels, ReplayModels, allow_rule,
        credential_failure, map_call_error, reply_of, to_request,
    };
    use hypertrial_contracts::{Cost, RecordId, RelPath, Text};
    use hypertrial_model::fake::{FakeProvider, Step};
    use hypertrial_model::{
        CallError, Gateway, Included as ModelIncluded, JsonLinesSink, MemorySink, PriceError,
        PriceTable, ProviderError, Request, RetryPolicy, SinkError, SyncWrite, TransferSink, Usage,
    };
    use hypertrial_orchestration::ports::{
        Clock, Included, ModelCallError, ModelCalls, ModelIdentity, ModelProvider, ModelRequest,
        Part, Timestamp,
    };
    use serde_json::json;
    use std::cell::RefCell;
    use std::io;
    use std::rc::Rc;
    use std::sync::Arc;
    use std::time::Duration;

    /// A clock that always reads the same instant.
    struct Fixed;

    impl Clock for Fixed {
        fn now(&self) -> Timestamp {
            Timestamp::new("2026-12-19T00:00:00Z").expect("timestamp")
        }
    }

    /// A transfer log that refuses every write, as a full disk does.
    struct FullDisk;

    impl io::Write for FullDisk {
        fn write(&mut self, _: &[u8]) -> io::Result<usize> {
            Err(io::Error::other("no space left on device"))
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    impl SyncWrite for FullDisk {
        fn sync_to_disk(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    const MODEL: &str = "claude-haiku-5-5";

    fn call(id: &str) -> RecordId {
        RecordId::new(id).expect("call id")
    }

    fn usage() -> Usage {
        Usage {
            input_tokens: 100,
            output_tokens: 20,
            cache_write_tokens: 0,
            cache_read_tokens: 0,
        }
    }

    /// A request with a schema, one instruction and one included file, as the stages send.
    fn request(id: &str) -> ModelRequest {
        ModelRequest {
            call: call(id),
            stage: Text::new("claims-stated").expect("stage"),
            prompt_version: Text::new("claims-stated/3").expect("prompt"),
            parts: vec![
                Part::Instruction("Name the claims.".to_owned()),
                Part::Included(Included::new(
                    RelPath::new("README.md").expect("path"),
                    None,
                    b"A bounded queue.".to_vec(),
                )),
            ],
            schema: json!({
                "type": "object",
                "properties": {"ok": {"type": "boolean"}},
                "required": ["ok"],
                "additionalProperties": false,
            }),
            max_output_tokens: 256,
        }
    }

    fn gateway(provider: FakeProvider, cap_micro: u64, sink: Arc<dyn TransferSink>) -> Gateway {
        Gateway::new(
            Box::new(provider),
            Arc::new(PriceTable::builtin().expect("the built-in table")),
            Cost::from_micro_dollars(cap_micro),
            allow_rule(),
            sink,
            &[],
        )
        .expect("gateway")
    }

    fn live(gateway: Gateway, model: &str) -> LiveModels {
        LiveModels::new(
            gateway,
            ModelIdentity::new(ModelProvider::Anthropic, Text::new(model).expect("model")),
            Box::new(Fixed),
            Rc::default(),
        )
    }

    /// The port's error, with the charge or stop it carries, so a table can compare them.
    #[derive(Debug, PartialEq, Eq)]
    enum Mapped {
        BudgetStop(u64),
        Refused(u64),
        Failed(u64),
        Uncertain(u64),
        NotSent,
        Truncated(u64),
    }

    fn shape(error: ModelCallError, expected_call: &RecordId) -> Mapped {
        match error {
            ModelCallError::BudgetStop { spent } => Mapped::BudgetStop(spent.micro_dollars()),
            ModelCallError::Refused { call, charged } => {
                assert_eq!(&call, expected_call, "a refusal names its call");
                Mapped::Refused(charged.micro_dollars())
            }
            ModelCallError::Failed { call, charged, .. } => {
                assert_eq!(&call, expected_call, "a failure names its call");
                Mapped::Failed(charged.micro_dollars())
            }
            ModelCallError::Uncertain {
                call,
                reported_cost,
            } => {
                assert_eq!(&call, expected_call, "an uncertain charge names its call");
                Mapped::Uncertain(reported_cost.micro_dollars())
            }
            ModelCallError::NotSent { call, reason } => {
                assert_eq!(&call, expected_call, "a call not sent names its call");
                assert!(!reason.is_empty(), "a call not sent says why");
                Mapped::NotSent
            }
            ModelCallError::Truncated { call, charged } => {
                assert_eq!(&call, expected_call, "a cut-off answer names its call");
                Mapped::Truncated(charged.micro_dollars())
            }
            other => panic!("the port has no other error: {other:?}"),
        }
    }

    #[test]
    fn every_gateway_error_maps_to_the_port_error_with_the_charge_it_carries() {
        let id = call("call-run-0001-1");
        let spent = || Cost::from_micro_dollars(999);
        let invalid = Request {
            call_id: id.clone(),
            model: Text::new(MODEL).expect("model"),
            prompt_version: Text::new("v1").expect("prompt"),
            system: String::new(),
            messages: Vec::new(),
            schema: None,
            max_output_tokens: 1,
            recorded_at: "2026-12-19T00:00:00Z".to_owned(),
        }
        .validate()
        .expect_err("a request with no messages is invalid");
        let attempts = |error: ProviderError, attempts: u32, waits: Vec<Duration>, micro: u64| {
            CallError::Provider {
                error,
                attempts,
                waits,
                cost: Cost::from_micro_dollars(micro),
            }
        };
        let cases: Vec<(&str, CallError, Mapped)> = vec![
            (
                "an invalid request",
                CallError::InvalidRequest(invalid),
                Mapped::Refused(0),
            ),
            (
                "a source the allow rule refuses",
                CallError::NotAllowed(ModelIncluded::Path("secret.env".to_owned())),
                Mapped::Refused(0),
            ),
            (
                "a reused call id",
                CallError::DuplicateCallId(id.clone()),
                Mapped::Refused(0),
            ),
            (
                "a model with no price",
                CallError::UnknownModel("no-such-model".to_owned()),
                Mapped::Refused(0),
            ),
            (
                "a price that cannot be computed",
                CallError::Pricing(PriceError::Overflow),
                Mapped::Refused(0),
            ),
            (
                "a request that did not encode",
                attempts(ProviderError::Timeout, 0, Vec::new(), 0),
                Mapped::Refused(0),
            ),
            (
                "a refused reply, charged for its attempt",
                attempts(
                    ProviderError::Refused {
                        usage: None,
                        model: None,
                    },
                    1,
                    Vec::new(),
                    17,
                ),
                Mapped::Uncertain(17),
            ),
            (
                "an answer that reached the output limit, charged its usage",
                attempts(
                    ProviderError::Truncated {
                        usage: None,
                        model: None,
                    },
                    1,
                    Vec::new(),
                    61,
                ),
                Mapped::Uncertain(61),
            ),
            (
                "a credential that could not be read before any send",
                attempts(
                    ProviderError::CredentialUnreadable {
                        message: "no sign-in".to_owned(),
                    },
                    1,
                    Vec::new(),
                    0,
                ),
                Mapped::NotSent,
            ),
            (
                "a credential that could not be read after a rate-limited send",
                attempts(
                    ProviderError::CredentialUnreadable {
                        message: "no sign-in".to_owned(),
                    },
                    2,
                    vec![Duration::from_secs(1)],
                    5_508,
                ),
                Mapped::Uncertain(5_508),
            ),
            (
                "a connection refused on the only attempt, before any send",
                attempts(
                    ProviderError::Transport {
                        before_send: true,
                        message: "the connection was refused",
                    },
                    1,
                    Vec::new(),
                    0,
                ),
                Mapped::NotSent,
            ),
            (
                "a retry the budget could not cover, after a refused connection on the only attempt",
                CallError::RetryOverBudget {
                    error: ProviderError::Transport {
                        before_send: true,
                        message: "the connection was refused",
                    },
                    attempts: 1,
                    waits: Vec::new(),
                    cost: Cost::from_micro_dollars(0),
                },
                Mapped::NotSent,
            ),
            (
                "a retry the budget could not cover, after a rate-limited send",
                CallError::RetryOverBudget {
                    error: ProviderError::RateLimited {
                        retry_after: None,
                        message: "slow down".to_owned(),
                    },
                    attempts: 1,
                    waits: Vec::new(),
                    cost: Cost::from_micro_dollars(7),
                },
                Mapped::Uncertain(7),
            ),
            (
                "a connection refused after retries, each charged nothing",
                attempts(
                    ProviderError::Transport {
                        before_send: true,
                        message: "the connection was refused",
                    },
                    4,
                    vec![
                        Duration::from_secs(1),
                        Duration::from_secs(2),
                        Duration::from_secs(4),
                    ],
                    0,
                ),
                Mapped::NotSent,
            ),
            (
                "a provider failure after retries",
                attempts(
                    ProviderError::Overloaded {
                        message: "busy".to_owned(),
                    },
                    4,
                    vec![Duration::from_secs(1), Duration::from_secs(2)],
                    90,
                ),
                Mapped::Uncertain(90),
            ),
            (
                "an HTTP authentication failure with an unconfirmed charge",
                attempts(
                    ProviderError::Auth {
                        status: 401,
                        message: "rejected".into(),
                    },
                    1,
                    Vec::new(),
                    7,
                ),
                Mapped::Uncertain(7),
            ),
            (
                "an HTTP invalid request with an unconfirmed charge",
                attempts(
                    ProviderError::InvalidRequest {
                        status: Some(400),
                        message: "rejected".into(),
                    },
                    1,
                    Vec::new(),
                    7,
                ),
                Mapped::Uncertain(7),
            ),
            (
                "multiple pre-send attempts with zero charge and no remaining retry budget",
                CallError::RetryOverBudget {
                    error: ProviderError::Transport {
                        before_send: true,
                        message: "refused",
                    },
                    attempts: 3,
                    waits: Vec::new(),
                    cost: Cost::from_micro_dollars(0),
                },
                Mapped::NotSent,
            ),
            (
                "a timeout after one attempt",
                attempts(ProviderError::Timeout, 1, Vec::new(), 42),
                Mapped::Uncertain(42),
            ),
            (
                "a log write that failed before any send, which charged nothing",
                CallError::Log {
                    error: SinkError::new("disk full"),
                    cost: Cost::from_micro_dollars(0),
                },
                Mapped::Uncertain(0),
            ),
            (
                "a log write that failed after a billed reply",
                CallError::Log {
                    error: SinkError::new("disk full"),
                    cost: Cost::from_micro_dollars(13),
                },
                Mapped::Uncertain(13),
            ),
            (
                "a reply above its reservation, charged its actual cost",
                CallError::BoundExceeded {
                    reserved: Cost::from_micro_dollars(10),
                    actual: Cost::from_micro_dollars(12),
                    completion: None,
                },
                Mapped::Failed(12),
            ),
        ];
        for (name, error, expected) in cases {
            let mapped = map_call_error(error, &id, spent);
            assert_eq!(shape(mapped, &id), expected, "{name}");
        }
    }

    #[test]
    fn a_connection_failure_gives_its_phrase_as_the_reason_and_is_charged_by_its_attempts() {
        let id = call("call-run-0001-1");
        let spent = || Cost::from_micro_dollars(999);
        let transport = |before_send: bool, attempts: u32, micro: u64, message: &'static str| {
            CallError::Provider {
                error: ProviderError::Transport {
                    before_send,
                    message,
                },
                attempts,
                waits: Vec::new(),
                cost: Cost::from_micro_dollars(micro),
            }
        };
        assert_eq!(
            map_call_error(
                transport(true, 1, 0, "the connection was refused"),
                &id,
                spent
            ),
            ModelCallError::NotSent {
                call: id.clone(),
                reason: "the connection was refused",
            }
        );
        assert_eq!(
            map_call_error(
                transport(true, 4, 0, "the connection was refused"),
                &id,
                spent
            ),
            ModelCallError::NotSent {
                call: id.clone(),
                reason: "the connection was refused",
            },
            "all attempts failed before sending"
        );
        assert_eq!(
            map_call_error(
                transport(false, 1, 9, "the connection was reset or closed"),
                &id,
                spent
            ),
            ModelCallError::Uncertain {
                call: id.clone(),
                reported_cost: Cost::from_micro_dollars(9),
            },
            "a failure after the send is charged what its attempt cost"
        );
    }

    #[test]
    fn a_connection_refused_on_the_only_attempt_is_not_sent_and_charged_nothing() {
        let provider = FakeProvider::new("fake");
        provider.push(Step::Fail(ProviderError::Transport {
            before_send: true,
            message: "the connection was refused",
        }));
        let sink = Arc::new(MemorySink::new());
        let gateway = gateway(provider, 10_000_000, sink.clone()).with_retry(RetryPolicy {
            max_attempts: 1,
            ..RetryPolicy::default()
        });
        let budget = gateway.budget_handle();
        let models = live(gateway, MODEL);
        assert_eq!(
            models.call(&request("call-run-0001-1")),
            Err(ModelCallError::NotSent {
                call: call("call-run-0001-1"),
                reason: "the connection was refused",
            })
        );
        assert_eq!(budget.spent(), Cost::from_micro_dollars(0));
        assert_eq!(budget.remaining(), Cost::from_micro_dollars(10_000_000));
        let entries = sink.entries();
        assert_eq!(entries.len(), 1, "the attempt is in the transfer log");
        assert_eq!(entries[0].cost, Cost::from_micro_dollars(0));
        assert_eq!(
            entries[0].cause.as_deref(),
            Some("the connection was refused")
        );
    }

    #[test]
    fn a_refused_connection_whose_retry_the_budget_cannot_cover_is_not_sent_and_names_the_budget() {
        let built = to_request(
            &request("call-run-0001-1"),
            &Text::new(MODEL).expect("model"),
            "2026-12-19T00:00:00Z",
        )
        .expect("the request converts");
        // The worst case of one attempt is the whole cap, so the first attempt fits and its retry does not.
        let worst = gateway(
            FakeProvider::new("fake"),
            10_000_000,
            Arc::new(MemorySink::new()),
        )
        .worst_case(&built)
        .expect("priced");
        let provider = FakeProvider::new("fake");
        provider.push(Step::Fail(ProviderError::Transport {
            before_send: true,
            message: "the connection was refused",
        }));
        let sink = Arc::new(MemorySink::new());
        let gateway = gateway(provider, worst.micro_dollars(), sink.clone());
        let budget = gateway.budget_handle();
        let models = live(gateway, MODEL);
        assert_eq!(
            models.call(&request("call-run-0001-1")),
            Err(ModelCallError::NotSent {
                call: call("call-run-0001-1"),
                reason: BUDGET_RETRY_REASON,
            })
        );
        assert_eq!(budget.spent(), Cost::from_micro_dollars(0));
        assert_eq!(budget.remaining(), worst);
        assert_eq!(
            sink.entries().len(),
            1,
            "the one attempt is in the log, and no retry is"
        );
    }

    #[test]
    fn a_rate_limit_whose_retry_the_budget_cannot_cover_fails_with_its_charge_and_nothing_left() {
        let built = to_request(
            &request("call-run-0001-1"),
            &Text::new(MODEL).expect("model"),
            "2026-12-19T00:00:00Z",
        )
        .expect("the request converts");
        let worst = gateway(
            FakeProvider::new("fake"),
            10_000_000,
            Arc::new(MemorySink::new()),
        )
        .worst_case(&built)
        .expect("priced");
        let provider = FakeProvider::new("fake");
        provider.push(Step::Fail(ProviderError::RateLimited {
            retry_after: None,
            message: "slow down".to_owned(),
        }));
        let sink = Arc::new(MemorySink::new());
        let gateway = gateway(provider, worst.micro_dollars(), sink.clone());
        let budget = gateway.budget_handle();
        let models = live(gateway, MODEL);
        // The first attempt was sent and is charged its worst case, so the call is failed, not not-sent.
        assert_eq!(
            models.call(&request("call-run-0001-1")),
            Err(ModelCallError::Uncertain {
                call: call("call-run-0001-1"),
                reported_cost: worst,
            })
        );
        assert_eq!(budget.spent(), worst);
        assert_eq!(
            budget.remaining(),
            Cost::from_micro_dollars(worst.micro_dollars() - worst.micro_dollars())
        );
        assert_eq!(
            sink.entries().len(),
            1,
            "the one attempt is in the log, and no retry is"
        );
    }

    #[test]
    fn a_budget_stop_carries_what_had_been_spent() {
        let error = map_call_error(
            CallError::OverBudget(over_budget()),
            &call("call-run-0001-1"),
            || Cost::from_micro_dollars(555),
        );
        assert_eq!(
            error,
            ModelCallError::BudgetStop {
                spent: Cost::from_micro_dollars(555)
            }
        );
    }

    /// A real over-budget error: a cap of one micro-dollar cannot cover any call.
    fn over_budget() -> hypertrial_model::BudgetError {
        let gateway = gateway(FakeProvider::new("fake"), 1, Arc::new(MemorySink::new()));
        match gateway.call(
            &to_request(
                &request("call-run-0001-1"),
                &Text::new(MODEL).expect("model"),
                "2026-12-19T00:00:00Z",
            )
            .expect("request"),
        ) {
            Err(CallError::OverBudget(error)) => error,
            other => panic!("expected an over-budget refusal, got {other:?}"),
        }
    }

    /// A request as a stage sends it: an instruction, one included code file and one obligation record.
    fn stage_request(stage: &str, schema: serde_json::Value) -> ModelRequest {
        ModelRequest {
            call: call("call-run-0001-1"),
            stage: Text::new(stage).expect("stage"),
            prompt_version: Text::new(&format!("{stage}/1")).expect("prompt"),
            parts: vec![
                Part::Instruction("Reply with JSON only.".to_owned()),
                Part::Included(Included::new(
                    RelPath::new("src/waiting_queue/queue.py").expect("path"),
                    None,
                    b"class WaitingQueue:\n    pass\n".to_vec(),
                )),
                Part::Record {
                    id: RecordId::new("obl-0033").expect("record"),
                    json: "{}".to_owned(),
                },
            ],
            schema,
            max_output_tokens: 8_192,
        }
    }

    #[test]
    fn every_stage_schema_is_accepted_before_the_send() {
        use hypertrial_orchestration::prompt::{
            check_review, checks, checks_change, claims_inferred, claims_stated, edges, fidelity,
            missing_claim, obligations, sources_disagree,
        };
        let stages = [
            (claims_stated::STAGE, claims_stated::schema()),
            (claims_inferred::STAGE, claims_inferred::schema()),
            (edges::STAGE, edges::schema()),
            (fidelity::STAGE, fidelity::schema()),
            (obligations::STAGE, obligations::schema()),
            (checks::STAGE, checks::schema()),
            (checks_change::STAGE, checks_change::schema()),
            (check_review::STAGE, check_review::schema()),
            (sources_disagree::STAGE, sources_disagree::schema()),
            (missing_claim::STAGE, missing_claim::schema()),
        ];
        for (stage, schema) in stages {
            let built = to_request(
                &stage_request(stage, schema),
                &Text::new("claude-opus-5-5").expect("model"),
                "2026-12-20T00:00:00Z",
            )
            .expect("the request converts");
            let gw = gateway(
                FakeProvider::new("fake"),
                5_000_000,
                Arc::new(MemorySink::new()),
            );
            if let Err(error) = gw.worst_case(&built) {
                panic!("the {stage} request is refused before the send: {error:?}");
            }
        }
    }

    #[test]
    fn a_request_the_gateway_refuses_before_the_send_is_not_sent_with_its_reason() {
        let models = live(
            gateway(
                FakeProvider::new("fake"),
                5_000_000,
                Arc::new(MemorySink::new()),
            ),
            MODEL,
        );
        let mut bad_schema = request("call-run-0001-1");
        bad_schema.schema = json!({"type": "number"});
        assert_eq!(
            models.worst_case(&bad_schema),
            Err(ModelCallError::NotSent {
                call: call("call-run-0001-1"),
                reason: "the schema uses a keyword outside the supported subset",
            })
        );

        let mut refused_source = request("call-run-0001-1");
        refused_source.parts.push(Part::Included(Included::new(
            RelPath::new("secret.env").expect("path"),
            None,
            b"TOKEN=1\n".to_vec(),
        )));
        assert_eq!(
            models.worst_case(&refused_source),
            Err(ModelCallError::NotSent {
                call: call("call-run-0001-1"),
                reason: "the allow rule does not permit a source of this call",
            }),
            "the reason is fixed text, so it does not name the path"
        );

        let mut not_text = request("call-run-0001-1");
        not_text.parts = vec![Part::Included(Included::new(
            RelPath::new("README.md").expect("path"),
            None,
            vec![0xff, 0xfe],
        ))];
        assert_eq!(
            models.worst_case(&not_text),
            Err(ModelCallError::NotSent {
                call: call("call-run-0001-1"),
                reason: "a source is not UTF-8 text",
            })
        );
    }

    #[test]
    fn an_over_budget_call_is_a_budget_stop_and_nothing_is_charged() {
        let models = live(
            gateway(FakeProvider::new("fake"), 1, Arc::new(MemorySink::new())),
            MODEL,
        );
        let request = request("call-run-0001-1");
        assert_eq!(
            models.worst_case(&request),
            Err(ModelCallError::BudgetStop {
                spent: Cost::from_micro_dollars(0)
            })
        );
        assert_eq!(
            models.call(&request),
            Err(ModelCallError::BudgetStop {
                spent: Cost::from_micro_dollars(0)
            })
        );
    }

    #[test]
    fn a_worst_case_within_the_budget_is_returned_and_bounds_the_call() {
        let models = live(
            gateway(
                FakeProvider::new("fake"),
                10_000_000,
                Arc::new(MemorySink::new()),
            ),
            MODEL,
        );
        let request = request("call-run-0001-1");
        let worst = models.worst_case(&request).expect("the worst case");
        assert!(worst.micro_dollars() > 0);
        let provider = FakeProvider::new("fake");
        provider.push(Step::Answer {
            text: "{\"ok\": true}".to_owned(),
            usage: usage(),
        });
        let models = live(
            gateway(provider, 10_000_000, Arc::new(MemorySink::new())),
            MODEL,
        );
        let reply = models.call(&request).expect("the reply");
        assert!(reply.cost.micro_dollars() <= worst.micro_dollars());
    }

    #[test]
    fn an_answer_is_a_reply_that_echoes_its_call_and_states_its_cost() {
        let provider = FakeProvider::new("fake");
        provider.push(Step::Answer {
            text: "{\"ok\": true}".to_owned(),
            usage: usage(),
        });
        let models = live(
            gateway(provider, 10_000_000, Arc::new(MemorySink::new())),
            MODEL,
        );
        let reply = models.call(&request("call-run-0001-1")).expect("the reply");
        assert_eq!(reply.value, json!({"ok": true}));
        assert_eq!(reply.call, call("call-run-0001-1"));
        assert_eq!(reply.model.as_str(), MODEL);
        assert!(reply.cost.micro_dollars() > 0);
    }

    #[test]
    fn a_refused_call_is_refused_with_the_worst_case_it_was_charged() {
        let provider = FakeProvider::new("fake");
        provider.push(Step::Fail(ProviderError::Refused {
            usage: None,
            model: None,
        }));
        let models = live(
            gateway(provider, 10_000_000, Arc::new(MemorySink::new())),
            MODEL,
        );
        let error = models
            .call(&request("call-run-0001-1"))
            .expect_err("refused");
        match error {
            ModelCallError::Uncertain {
                call,
                reported_cost,
            } => {
                assert_eq!(call, self::call("call-run-0001-1"));
                assert!(
                    reported_cost.micro_dollars() > 0,
                    "a refused attempt has an unconfirmed charge"
                );
            }
            other => panic!("expected an uncertain charge, got {other:?}"),
        }
    }

    #[test]
    fn a_malformed_answer_is_a_failed_call_charged_its_usage() {
        let provider = FakeProvider::new("fake");
        provider.push(Step::Answer {
            text: "not json at all".to_owned(),
            usage: usage(),
        });
        let gateway = gateway(provider, 10_000_000, Arc::new(MemorySink::new()));
        let models = live(gateway, MODEL);
        let error = models
            .call(&request("call-run-0001-1"))
            .expect_err("malformed");
        assert!(matches!(error, ModelCallError::Failed { .. }), "{error:?}");
    }

    #[test]
    fn a_sign_in_that_cannot_be_read_keeps_its_message_and_charges_nothing() {
        let provider = FakeProvider::new("fake");
        provider.push(Step::Fail(ProviderError::CredentialUnreadable {
            message: "the ant sign-in cannot be used: the ant output is empty".to_owned(),
        }));
        let failed: Rc<RefCell<Option<CredentialFailure>>> = Rc::default();
        let models = LiveModels::new(
            gateway(provider, 10_000_000, Arc::new(MemorySink::new())),
            ModelIdentity::new(ModelProvider::Anthropic, Text::new(MODEL).expect("model")),
            Box::new(Fixed),
            Rc::clone(&failed),
        );
        let error = models
            .call(&request("call-run-0001-1"))
            .expect_err("the sign-in fails");
        assert_eq!(
            error,
            ModelCallError::NotSent {
                call: call("call-run-0001-1"),
                reason: "its sign-in could not be read",
            },
            "nothing was sent for the attempt, so the port says it was not sent"
        );
        assert_eq!(
            failed.borrow().clone(),
            Some(CredentialFailure::Unreadable(
                "the ant sign-in cannot be used: the ant output is empty".to_owned()
            )),
            "the stop carries the cause"
        );
    }

    #[test]
    fn a_rejected_credential_is_recorded_as_sent_and_keeps_its_charge() {
        let provider = FakeProvider::new("fake");
        provider.push(Step::Fail(ProviderError::Auth {
            status: 401,
            message: "invalid x-api-key".to_owned(),
        }));
        let failed: Rc<RefCell<Option<CredentialFailure>>> = Rc::default();
        let models = LiveModels::new(
            gateway(provider, 10_000_000, Arc::new(MemorySink::new())),
            ModelIdentity::new(ModelProvider::Anthropic, Text::new(MODEL).expect("model")),
            Box::new(Fixed),
            Rc::clone(&failed),
        );
        match models.call(&request("call-run-0001-1")) {
            Err(ModelCallError::Uncertain {
                call,
                reported_cost,
            }) => {
                assert_eq!(call, self::call("call-run-0001-1"));
                assert!(
                    reported_cost.micro_dollars() > 0,
                    "the rejected attempt was sent"
                );
            }
            other => panic!("expected an uncertain charge, got {other:?}"),
        }
        assert_eq!(*failed.borrow(), Some(CredentialFailure::Rejected(401)));
        assert_eq!(
            CredentialFailure::Rejected(401).cause(true),
            "the API rejected the sign-in (status 401)"
        );
        assert_eq!(
            CredentialFailure::Rejected(403).cause(false),
            "the API rejected the key (status 403)"
        );
    }

    #[test]
    fn a_provider_rejection_with_a_status_does_not_set_the_sign_in_flag() {
        let provider = FakeProvider::new("fake");
        provider.push(Step::Fail(ProviderError::InvalidRequest {
            status: Some(400),
            message: "bad request".to_owned(),
        }));
        let failed: Rc<RefCell<Option<CredentialFailure>>> = Rc::default();
        let models = LiveModels::new(
            gateway(provider, 10_000_000, Arc::new(MemorySink::new())),
            ModelIdentity::new(ModelProvider::Anthropic, Text::new(MODEL).expect("model")),
            Box::new(Fixed),
            Rc::clone(&failed),
        );
        assert!(models.call(&request("call-run-0001-1")).is_err());
        assert!(failed.borrow().is_none());
    }

    #[test]
    fn a_sign_in_failure_is_a_credential_error_whatever_was_charged() {
        let failure = |attempts, micro| CallError::Provider {
            error: ProviderError::CredentialUnreadable {
                message: "the ant sign-in cannot be used".to_owned(),
            },
            attempts,
            waits: Vec::new(),
            cost: Cost::from_micro_dollars(micro),
        };
        assert!(credential_failure(&failure(1, 0)).is_some());
        assert!(
            credential_failure(&failure(2, 0)).is_some(),
            "a sign-in that fails after a retry is still a sign-in failure"
        );
        assert!(
            credential_failure(&failure(2, 5_508)).is_some(),
            "an earlier attempt that was charged does not hide the sign-in failure"
        );
        assert_eq!(
            credential_failure(&failure(1, 0)),
            Some(CredentialFailure::Unreadable(
                "the ant sign-in cannot be used".to_owned()
            )),
            "the message is passed on"
        );
    }

    #[test]
    fn a_request_that_is_invalid_with_no_status_is_not_a_sign_in_failure() {
        // A request that did not encode, or a provider rejection with no status, has the shape the sign-in failure used
        // to be matched by. It is not one.
        let invalid = |status, attempts| CallError::Provider {
            error: ProviderError::InvalidRequest {
                status,
                message: String::new(),
            },
            attempts,
            waits: Vec::new(),
            cost: Cost::from_micro_dollars(0),
        };
        assert!(
            credential_failure(&invalid(None, 0)).is_none(),
            "an encode failure"
        );
        assert!(
            credential_failure(&invalid(None, 1)).is_none(),
            "a request with no status"
        );
        assert!(
            credential_failure(&invalid(Some(400), 1)).is_none(),
            "a rejection"
        );
        assert!(
            credential_failure(&CallError::Provider {
                error: ProviderError::Timeout,
                attempts: 1,
                waits: Vec::new(),
                cost: Cost::from_micro_dollars(0),
            })
            .is_none()
        );
    }

    #[test]
    fn an_unknown_model_is_refused_before_anything_is_sent() {
        let models = live(
            gateway(
                FakeProvider::new("fake"),
                10_000_000,
                Arc::new(MemorySink::new()),
            ),
            "no-such-model",
        );
        assert_eq!(
            models.call(&request("call-run-0001-1")),
            Err(ModelCallError::Refused {
                call: call("call-run-0001-1"),
                charged: Cost::from_micro_dollars(0),
            })
        );
    }

    #[test]
    fn a_transfer_log_that_cannot_be_written_stops_the_call_before_any_send() {
        let sink: Arc<dyn TransferSink> = Arc::new(JsonLinesSink::new(FullDisk));
        let provider = FakeProvider::new("fake");
        provider.push(Step::Answer {
            text: "{\"ok\": true}".to_owned(),
            usage: usage(),
        });
        let models = live(gateway(provider, 10_000_000, sink), MODEL);
        let error = models
            .call(&request("call-run-0001-1"))
            .expect_err("the log refuses");
        assert_eq!(
            error,
            ModelCallError::Uncertain {
                call: call("call-run-0001-1"),
                reported_cost: Cost::from_micro_dollars(0),
            },
            "a transfer log failure requires reconciliation"
        );
    }

    #[test]
    fn replay_refuses_every_call_and_names_it() {
        let request = request("call-run-0001-1");
        let expected = ModelCallError::Refused {
            call: call("call-run-0001-1"),
            charged: Cost::from_micro_dollars(0),
        };
        let replay = ReplayModels::new(ModelIdentity::new(
            ModelProvider::Anthropic,
            Text::new(MODEL).expect("model"),
        ));
        assert_eq!(replay.worst_case(&request), Err(expected.clone()));
        assert_eq!(replay.call(&request), Err(expected));
    }

    #[test]
    fn a_reply_that_names_another_call_is_a_failed_call() {
        let answered = hypertrial_model::Completion {
            call_id: call("call-other"),
            provider: "fake".to_owned(),
            model: Text::new(MODEL).expect("model"),
            prompt_version: Text::new("v1").expect("prompt"),
            response: hypertrial_model::Response {
                text: "{}".to_owned(),
                json: Some(json!({})),
                stop_reason: hypertrial_model::StopReason::EndTurn,
                usage: usage(),
                provider_request_id: None,
                message_id: "msg".to_owned(),
                model: MODEL.to_owned(),
                response_digest: hypertrial_contracts::Digest::of_bytes(b"{}"),
                response_bytes: 2,
            },
            cost: Cost::from_micro_dollars(5),
            attempts: 1,
            waits: Vec::new(),
        };
        assert_eq!(
            reply_of(answered, &call("call-run-0001-1")),
            Err(ModelCallError::Failed {
                call: call("call-run-0001-1"),
                charged: Cost::from_micro_dollars(5),
                reason: "the reply answers another call",
            })
        );
    }

    #[test]
    fn a_part_that_is_not_text_is_not_sent_with_its_reason() {
        let mut bad = request("call-run-0001-1");
        bad.parts = vec![Part::Included(Included::new(
            RelPath::new("README.md").expect("path"),
            None,
            vec![0xff, 0xfe],
        ))];
        assert_eq!(
            to_request(
                &bad,
                &Text::new(MODEL).expect("model"),
                "2026-12-19T00:00:00Z"
            ),
            Err(ModelCallError::NotSent {
                call: call("call-run-0001-1"),
                reason: "a source is not UTF-8 text",
            })
        );
    }

    #[test]
    fn records_and_sources_of_the_build_are_allowed_and_nothing_else() {
        let allowed = [
            ModelIncluded::Path("README.md".to_owned()),
            ModelIncluded::Path("waiting_queue/__init__.py".to_owned()),
            ModelIncluded::Path("docs/spec.rst".to_owned()),
            ModelIncluded::Record(call("clm-0001")),
            ModelIncluded::Record(call("obl-0012")),
        ];
        for inclusion in allowed {
            assert!(
                allow_rule().check(std::slice::from_ref(&inclusion)).is_ok(),
                "{inclusion:?}"
            );
        }
        let refused = [
            ModelIncluded::Path("secret.env".to_owned()),
            ModelIncluded::Path(".env".to_owned()),
            ModelIncluded::Record(call("call-run-0001-1")),
            ModelIncluded::Record(call("succeeds-clm-0001-clm-0002")),
        ];
        for inclusion in refused {
            assert!(
                allow_rule()
                    .check(std::slice::from_ref(&inclusion))
                    .is_err(),
                "{inclusion:?}"
            );
        }
    }

    #[test]
    fn a_built_request_names_its_model_schema_and_sources() {
        let built = to_request(
            &request("call-run-0001-1"),
            &Text::new(MODEL).expect("model"),
            "2026-12-19T00:00:00Z",
        )
        .expect("request");
        assert_eq!(built.call_id, call("call-run-0001-1"));
        assert_eq!(built.model.as_str(), MODEL);
        assert_eq!(built.messages.len(), 1);
        assert_eq!(built.messages[0].parts.len(), 2);
        assert!(built.schema.is_some());
        assert_eq!(built.recorded_at, "2026-12-19T00:00:00Z");
        let source = match built.messages[0].parts[1].clone() {
            hypertrial_model::Part::Source { source, .. } => source,
            _ => panic!("the second part is a source"),
        };
        assert_eq!(source, ModelIncluded::Path("README.md".to_owned()));
    }
}
