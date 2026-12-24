//! A scripted provider and a secret store for other crates' tests. They are built with the `fake` feature.
//!
//! Its calls go through [`Gateway`](crate::Gateway) like any provider's, so the budget, the allow rule and the transfer
//! log all apply. It answers from a queue of [`Step`]s and records the body of every attempt it receives. [`FakeStore`]
//! holds one value, or fails, and reads no Keychain and no environment variable.

use crate::credentials::{CredentialError, SecretSource, SecretStore};
use crate::provider::{Attempt, Failure, Provider, ProviderError, ReplyFacts};
use crate::request::Request;
use crate::response::{Response, StopReason, Usage};
use crate::strict;
use serde_json::{Value, json};
use std::collections::VecDeque;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, PoisonError};
use zeroize::Zeroizing;

/// A secret store for other crates' tests. It holds one value for every source, or has none, or cannot be read, and it
/// counts its reads. It reads no Keychain and no environment variable.
#[derive(Debug)]
pub struct FakeStore {
    outcome: Result<Option<String>, &'static str>,
    reads: AtomicUsize,
    sources: Mutex<Vec<SecretSource>>,
}

impl FakeStore {
    /// A store that holds `value` for every source.
    pub fn holding(value: &str) -> Self {
        Self {
            outcome: Ok(Some(value.to_owned())),
            reads: AtomicUsize::new(0),
            sources: Mutex::default(),
        }
    }

    /// A store that holds no value for any source.
    pub fn empty() -> Self {
        Self {
            outcome: Ok(None),
            reads: AtomicUsize::new(0),
            sources: Mutex::default(),
        }
    }

    /// A store that cannot be read. `reason` is the fixed phrase its error gives.
    pub fn unreadable(reason: &'static str) -> Self {
        Self {
            outcome: Err(reason),
            reads: AtomicUsize::new(0),
            sources: Mutex::default(),
        }
    }

    /// How many times the store has been read.
    pub fn reads(&self) -> usize {
        self.reads.load(Ordering::SeqCst)
    }

    /// The source of each read, in order. It shows which item a caller read, when the store answers alike for every source.
    pub fn sources(&self) -> Vec<SecretSource> {
        self.sources
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

impl SecretStore for FakeStore {
    fn read(&self, source: &SecretSource) -> Result<Option<Zeroizing<String>>, CredentialError> {
        self.reads.fetch_add(1, Ordering::SeqCst);
        self.sources
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(source.clone());
        match &self.outcome {
            Ok(value) => Ok(value.as_ref().map(|text| Zeroizing::new(text.clone()))),
            Err(reason) => Err(CredentialError::Store(reason)),
        }
    }
}

/// One scripted outcome, used by the next attempt.
#[derive(Debug, Clone, PartialEq)]
pub enum Step {
    /// Answer with `text` and report `usage`. The text is parsed as JSON when the request asked for structured output.
    Answer {
        /// The answer's text.
        text: String,
        /// The usage to report.
        usage: Usage,
    },
    /// Fail with this error.
    Fail(ProviderError),
    /// Fail with this error after an HTTP reply with these facts, as a status error or a refused reply would.
    FailWithReply {
        /// The error the attempt fails with.
        error: ProviderError,
        /// What the reply carried.
        reply: ReplyFacts,
    },
}

/// A provider that answers from a script.
#[derive(Debug)]
pub struct FakeProvider {
    name: String,
    steps: Mutex<VecDeque<Step>>,
    bodies: Mutex<Vec<Vec<u8>>>,
}

impl FakeProvider {
    /// A fake named `name`, with an empty script.
    pub fn new(name: &str) -> Self {
        Self {
            name: name.to_owned(),
            steps: Mutex::new(VecDeque::new()),
            bodies: Mutex::new(Vec::new()),
        }
    }

    /// Queues the outcome of a later attempt.
    pub fn push(&self, step: Step) {
        self.steps
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push_back(step);
    }

    /// The body of every attempt that reached the provider, in order.
    pub fn bodies(&self) -> Vec<Vec<u8>> {
        self.bodies
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// How many attempts reached the provider.
    pub fn attempts(&self) -> usize {
        self.bodies
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .len()
    }
}

impl Provider for FakeProvider {
    fn name(&self) -> &str {
        &self.name
    }

    fn encode(&self, request: &Request) -> Result<Vec<u8>, ProviderError> {
        let messages = serde_json::to_value(&request.messages).unwrap_or(Value::Null);
        serde_json::to_vec(&json!({
            "model": request.model.as_str(),
            "max_tokens": request.max_output_tokens,
            "system": request.system,
            "messages": messages,
            "schema": request.schema,
        }))
        .map_err(|_| ProviderError::InvalidRequest {
            status: None,
            message: "the request cannot be encoded".to_owned(),
        })
    }

    fn exchange(&self, attempt: Attempt<'_>) -> Result<Response, Box<Failure>> {
        self.bodies
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(attempt.body().to_vec());
        let step = self
            .steps
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .pop_front();
        match step {
            None => Err(Failure::without_reply(ProviderError::Malformed {
                reason: "the fake provider has no scripted step",
                usage: None,
                model: None,
            })),
            Some(Step::Fail(error)) => Err(Failure::without_reply(error)),
            Some(Step::FailWithReply { error, reply }) => Err(Box::new(Failure {
                error,
                reply: Some(reply),
            })),
            Some(Step::Answer { text, usage }) => {
                // The fake's answer is an HTTP reply with a request id, whose body is the answer text.
                let reply = ReplyFacts::new(Some("fake-request"), text.as_bytes(), "");
                let structured = attempt.request().schema.is_some();
                let json = if structured {
                    match strict::parse_str(&text) {
                        Ok(json) => Some(json),
                        Err(flaw) => {
                            return Err(Box::new(Failure {
                                error: ProviderError::Malformed {
                                    reason: strict::answer_reason(flaw),
                                    usage: Some(usage),
                                    model: None,
                                },
                                reply: Some(reply),
                            }));
                        }
                    }
                } else {
                    None
                };
                Ok(Response {
                    json,
                    stop_reason: StopReason::EndTurn,
                    usage,
                    provider_request_id: reply.provider_request_id().cloned(),
                    message_id: "fake-message".to_owned(),
                    model: attempt.request().model.to_string(),
                    response_digest: reply.response_digest(),
                    response_bytes: reply.response_bytes(),
                    text,
                })
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::allow::AllowRule;
    use crate::budget::Budget;
    use crate::gateway::{CallError, Gateway};
    use crate::pricing::PriceTable;
    use crate::request::{Message, Part, Role};
    use crate::transfer::{FailureClass, MemorySink, Outcome};
    use hypertrial_contracts::Digest;
    use hypertrial_contracts::{Cost, RecordId, Text};
    use std::sync::Arc;

    fn request(schema: Option<Value>) -> Request {
        Request {
            call_id: RecordId::new("fake-call").expect("id"),
            model: Text::new("claude-haiku-5-5").expect("model"),
            prompt_version: Text::new("fake-v1").expect("prompt"),
            system: String::new(),
            messages: vec![Message {
                role: Role::User,
                parts: vec![Part::Text("go".to_owned())],
            }],
            schema,
            max_output_tokens: 64,
            recorded_at: "2026-12-19T00:00:00Z".to_owned(),
        }
    }

    fn gateway(fake: FakeProvider) -> (Gateway, Arc<MemorySink>, Arc<Budget>) {
        let sink = Arc::new(MemorySink::new());
        let cap = Cost::from_micro_dollars(1_000_000);
        let gateway = Gateway::new(
            Box::new(fake),
            Arc::new(PriceTable::builtin().expect("prices")),
            cap,
            AllowRule::default(),
            sink.clone(),
            &[],
        )
        .expect("a new log");
        let budget = gateway.budget_handle();
        (gateway, sink, budget)
    }

    #[test]
    fn a_scripted_answer_goes_through_the_gateway_and_is_logged() {
        let fake = FakeProvider::new("fake");
        fake.push(Step::Answer {
            text: "{\"ok\":true}".to_owned(),
            usage: Usage {
                input_tokens: 10,
                output_tokens: 4,
                ..Usage::default()
            },
        });
        let (gateway, sink, budget) = gateway(fake);
        let completion = gateway
            .call(&request(Some(serde_json::json!({"type": "object"}))))
            .expect("completes");
        assert_eq!(
            completion.response.json,
            Some(serde_json::json!({"ok": true}))
        );
        assert_eq!(sink.entries()[0].outcome, Outcome::Succeeded);
        assert_eq!(budget.spent(), completion.cost);
    }

    #[test]
    fn a_scripted_failure_is_returned_and_retried_when_retryable() {
        let fake = FakeProvider::new("fake");
        fake.push(Step::Fail(ProviderError::Overloaded {
            message: "busy".to_owned(),
        }));
        fake.push(Step::Answer {
            text: "free text".to_owned(),
            usage: Usage::default(),
        });
        let (gateway, _, _) = gateway(fake);
        let gateway = gateway.with_sleeper(Arc::new(NoWait));
        let completion = gateway.call(&request(None)).expect("the retry answers");
        assert_eq!(completion.attempts, 2);
    }

    #[test]
    fn a_failure_after_an_http_reply_logs_the_reply_facts() {
        let fake = FakeProvider::new("fake");
        let status_body = br#"{"type":"error","error":{"type":"api_error","message":"no"}}"#;
        fake.push(Step::FailWithReply {
            error: ProviderError::Api {
                status: 500,
                message: "no".to_owned(),
            },
            reply: ReplyFacts::new(Some("req_fake_500"), status_body, ""),
        });
        fake.push(Step::FailWithReply {
            error: ProviderError::Refused {
                usage: None,
                model: None,
            },
            reply: ReplyFacts::new(None, b"{}", ""),
        });
        let (gateway, sink, _) = gateway(fake);
        // A status error is not retried, so each call makes one attempt.
        assert!(gateway.call(&request(None)).is_err());
        let mut second = request(None);
        second.call_id = RecordId::new("fake-call-2").expect("id");
        assert!(gateway.call(&second).is_err());

        let entries = sink.entries();
        assert_eq!(entries.len(), 2, "{entries:?}");
        assert_eq!(entries[0].outcome, Outcome::Failed(FailureClass::Api));
        assert_eq!(
            entries[0].provider_request_id.as_deref(),
            Some("req_fake_500")
        );
        assert_eq!(
            entries[0].response_digest,
            Some(Digest::of_bytes(status_body))
        );
        assert_eq!(entries[0].response_bytes, Some(status_body.len() as u64));
        assert_eq!(entries[1].outcome, Outcome::Failed(FailureClass::Refused));
        assert_eq!(entries[1].provider_request_id, None);
        assert_eq!(entries[1].response_digest, Some(Digest::of_bytes(b"{}")));
        assert_eq!(entries[1].response_bytes, Some(2));
    }

    #[test]
    fn an_empty_script_is_a_malformed_failure_charged_the_worst_case() {
        let (gateway, _, budget) = gateway(FakeProvider::new("fake"));
        let result = gateway.call(&request(None));
        assert!(matches!(
            result,
            Err(CallError::Provider {
                error: ProviderError::Malformed { .. },
                ..
            })
        ));
        assert!(
            budget.spent().micro_dollars() > 0,
            "an unknown outcome is charged its worst case"
        );
    }

    #[test]
    fn a_structured_answer_that_is_not_json_is_malformed_with_its_usage() {
        let fake = FakeProvider::new("fake");
        fake.push(Step::Answer {
            text: "not json".to_owned(),
            usage: Usage {
                input_tokens: 2,
                output_tokens: 2,
                ..Usage::default()
            },
        });
        let (gateway, _, _) = gateway(fake);
        let result = gateway.call(&request(Some(serde_json::json!({}))));
        assert!(matches!(
            result,
            Err(CallError::Provider {
                error: ProviderError::Malformed { usage: Some(_), .. },
                ..
            })
        ));
    }

    #[test]
    fn a_structured_answer_that_repeats_a_key_is_refused_as_production_refuses_it() {
        let fake = FakeProvider::new("fake");
        fake.push(Step::Answer {
            text: r#"{"answer":true,"answer":false}"#.to_owned(),
            usage: Usage {
                input_tokens: 2,
                output_tokens: 2,
                ..Usage::default()
            },
        });
        let (gateway, _, _) = gateway(fake);
        let result = gateway.call(&request(Some(serde_json::json!({"type": "object"}))));
        assert!(
            matches!(
                result,
                Err(CallError::Provider {
                    error: ProviderError::Malformed {
                        reason: "the structured answer repeats an object key",
                        usage: Some(_),
                        ..
                    },
                    ..
                })
            ),
            "{result:?}"
        );
    }

    #[test]
    fn the_fake_records_the_bodies_it_received() {
        let fake = Arc::new(FakeProvider::new("fake"));
        fake.push(Step::Answer {
            text: "x".to_owned(),
            usage: Usage::default(),
        });
        // The gateway owns its provider, so the test keeps a second handle to read what it received.
        let sink = Arc::new(MemorySink::new());
        let gateway = Gateway::new(
            Box::new(SharedFake(Arc::clone(&fake))),
            Arc::new(PriceTable::builtin().expect("prices")),
            Cost::from_micro_dollars(1_000_000),
            AllowRule::default(),
            sink,
            &[],
        )
        .expect("a new log");
        gateway.call(&request(None)).expect("completes");
        assert_eq!(fake.attempts(), 1);
        let body = String::from_utf8_lossy(&fake.bodies()[0]).into_owned();
        assert!(
            body.contains("claude-haiku-5-5"),
            "the body names the model: {body}"
        );
    }

    /// Skips the backoff, so a retry test does not wait.
    struct NoWait;

    impl crate::gateway::Sleeper for NoWait {
        fn sleep(&self, _duration: std::time::Duration) {}
    }

    /// Lets a test keep a handle on a fake that the gateway owns.
    struct SharedFake(Arc<FakeProvider>);

    impl Provider for SharedFake {
        fn name(&self) -> &str {
            self.0.name()
        }

        fn encode(&self, request: &Request) -> Result<Vec<u8>, ProviderError> {
            self.0.encode(request)
        }

        fn exchange(&self, attempt: Attempt<'_>) -> Result<Response, Box<Failure>> {
            self.0.exchange(attempt)
        }
    }
}
