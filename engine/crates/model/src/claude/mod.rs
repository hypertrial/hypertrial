//! The Claude provider: the Anthropic Messages API over HTTPS. One streamed request per attempt, no tools.
//!
//! The request shape follows v1's `agent_claude.py`: a `system` string, a user message, and `output_config.format` for
//! a JSON Schema. Unlike v1, extended thinking and effort are not sent, and the transport is `ureq` rather than the
//! Python SDK. The request sets `"stream": true`, and the whole event stream is read before it is assembled into one
//! message (`stream`), which `reply` then judges.

mod endpoint;
mod reply;
mod stream;

use crate::credentials::{ApiKey, Credential};
use crate::provider::{Attempt, Failure, Provider, ProviderError, ReplyFacts};
use crate::request::{Message, Request, Role};
use crate::response::Response;
use crate::schema;
use endpoint::{Endpoint, Lookup, Resolve, system_resolve};
use serde_json::{Value, json};
use std::fmt;
use std::io::{ErrorKind, Read};
use std::time::Duration;

/// The Anthropic API base URL. The production provider sends the key only here.
pub const ANTHROPIC_BASE_URL: &str = "https://api.anthropic.com";
/// The API version header, which Anthropic requires on every request.
const API_VERSION: &str = "2023-06-01";
const DEFAULT_TIMEOUT: Duration = Duration::from_secs(300);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(30);
/// The largest reply read. A reply to the largest permitted output is far smaller.
const MAX_REPLY_BYTES: u64 = 8 * 1024 * 1024;
/// The fixed phrases of a transport failure. Each names the phase that failed. None holds a URL, a host, an address, an
/// error's text or a secret. The model README lists which error each one comes from.
const NAME_NOT_RESOLVED: &str = "the name could not be resolved";
const NAME_LOOKUP_TIMED_OUT: &str = "the name lookup timed out";
const REFUSED: &str = "the connection was refused";
const UNREACHABLE: &str = "the host or network was unreachable";
const TIMED_OUT: &str = "the connection timed out";
const TLS_FAILED: &str = "the TLS handshake failed";
const RESET_OR_CLOSED: &str = "the connection was reset or closed";
const NOT_HTTP: &str = "the reply was not valid HTTP";
const CONNECTION_FAILED: &str = "the connection failed";
/// The longest the name lookup before a send may take. It is counted in the attempt's time limit.
const LOOKUP_LIMIT: Duration = Duration::from_secs(30);

/// A configuration the provider refuses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ConfigError {
    reason: &'static str,
}

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "invalid Claude provider configuration: {}", self.reason)
    }
}

impl std::error::Error for ConfigError {}

/// The Anthropic Messages API, over HTTPS.
pub struct ClaudeProvider {
    credential: Credential,
    endpoint: Endpoint,
    timeout: Duration,
    agent: ureq::Agent,
    resolve: Resolve,
}

impl ClaudeProvider {
    /// A provider for the Anthropic API at `https://api.anthropic.com`, signed with `key`, with a 300-second limit on the
    /// send and the reply of each attempt.
    pub fn new(key: ApiKey) -> Self {
        Self::with_credential(Credential::ApiKey(key))
    }

    /// A provider for the Anthropic API at `https://api.anthropic.com`, signed with `credential`, with a 300-second limit
    /// on the send and the reply of each attempt.
    pub fn with_credential(credential: Credential) -> Self {
        Self::build(
            credential,
            Endpoint::parse(ANTHROPIC_BASE_URL).expect("the production origin parses"),
            DEFAULT_TIMEOUT,
        )
    }

    /// A provider for a loopback stub server, such as `http://127.0.0.1:9000`. This exists for tests, and it is compiled
    /// only with the `loopback-test` feature, which only this crate's own dev-dependency enables. It refuses any host
    /// other than `127.0.0.1`, `::1`, `localhost` or a name under `.invalid`, which should not resolve, so the key should
    /// not leave the machine through it.
    #[cfg(feature = "loopback-test")]
    pub fn with_loopback_base_url_for_tests(
        key: ApiKey,
        base_url: &str,
    ) -> Result<Self, ConfigError> {
        Self::with_loopback_credential_for_tests(Credential::ApiKey(key), base_url)
    }

    /// The same as `with_loopback_base_url_for_tests`, with any credential, such as the `ant` sign-in. Only tests use it.
    #[cfg(feature = "loopback-test")]
    pub fn with_loopback_credential_for_tests(
        credential: Credential,
        base_url: &str,
    ) -> Result<Self, ConfigError> {
        let endpoint = Endpoint::parse(base_url).map_err(|_| ConfigError {
            reason: "the base URL is not an http or https origin",
        })?;
        if !endpoint.is_test_destination() {
            return Err(ConfigError {
                reason: "the test base URL must name 127.0.0.1, ::1, localhost or a name under .invalid",
            });
        }
        Ok(Self::build(credential, endpoint, DEFAULT_TIMEOUT))
    }

    /// The same provider with another limit on the send and the reply of each attempt. The whole attempt is bounded by
    /// `time_limit()`, which adds the name lookup and the sign-in.
    pub fn with_timeout(self, timeout: Duration) -> Self {
        Self::build(self.credential, self.endpoint, timeout)
    }

    fn build(credential: Credential, endpoint: Endpoint, timeout: Duration) -> Self {
        let config = ureq::Agent::config_builder()
            .timeout_global(Some(timeout))
            .timeout_connect(Some(CONNECT_TIMEOUT.min(timeout)))
            // Proxy variables (ALL_PROXY, HTTPS_PROXY, NO_PROXY) are not read: the key goes only to the endpoint.
            .proxy(None)
            // A redirect would resend the key elsewhere, so a redirect is returned as a status and not followed.
            .max_redirects(0)
            .max_redirects_will_error(false)
            // Error statuses come back as replies, so their bodies can be read and classified.
            .http_status_as_error(false)
            .user_agent("hypertrial-model")
            .build();
        Self {
            credential,
            endpoint,
            timeout,
            agent: ureq::Agent::new_with_config(config),
            resolve: system_resolve(),
        }
    }

    /// The name lookup before a send, within `limit`. Nothing is sent before it ends, so a name without an address, or a
    /// lookup that does not finish in time, ends the attempt with no sign-in read and no request byte written.
    fn resolve_before_send(&self, limit: Duration) -> Result<(), ProviderError> {
        let message = match self.endpoint.lookup(limit, &self.resolve) {
            Lookup::Found => return Ok(()),
            Lookup::NotFound => NAME_NOT_RESOLVED,
            Lookup::TimedOut => NAME_LOOKUP_TIMED_OUT,
        };
        Err(ProviderError::Transport {
            before_send: true,
            message,
        })
    }
}

impl fmt::Debug for ClaudeProvider {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ClaudeProvider")
            .field("endpoint", &self.endpoint.destination())
            .field("timeout", &self.timeout)
            .field("credential", &self.credential)
            .finish_non_exhaustive()
    }
}

impl Provider for ClaudeProvider {
    fn name(&self) -> &str {
        "anthropic"
    }

    fn destination(&self) -> String {
        self.endpoint.destination()
    }

    fn time_limit(&self) -> Duration {
        // An attempt may first look up the name and wait for the sign-in to answer, so both are counted with the request's.
        self.timeout
            .saturating_add(LOOKUP_LIMIT)
            .saturating_add(self.credential.sign_in_limit())
    }

    fn encode(&self, request: &Request) -> Result<Vec<u8>, ProviderError> {
        let messages: Vec<Value> = request.messages.iter().map(message_value).collect();
        let mut body = json!({
            "model": request.model.as_str(),
            "max_tokens": request.max_output_tokens,
            "messages": messages,
            "stream": true,
        });
        if !request.system.is_empty() {
            body["system"] = Value::from(request.system.as_str());
        }
        if let Some(schema) = &request.schema {
            body["output_config"] = json!({
                "format": { "type": "json_schema", "schema": schema::strip_unsupported(schema) },
            });
        }
        serde_json::to_vec(&body).map_err(|_| ProviderError::InvalidRequest {
            status: None,
            message: "the request cannot be encoded".to_owned(),
        })
    }

    fn exchange(&self, attempt: Attempt<'_>) -> Result<Response, Box<Failure>> {
        // `send` sets the facts of the HTTP reply as soon as the body is read, so they are kept on every outcome that read
        // one. A failure before the reply leaves them unset.
        let mut reply = None;
        self.send(attempt, &mut reply)
            .map_err(|error| Box::new(Failure { error, reply }))
    }
}

impl ClaudeProvider {
    /// One attempt. `reply` receives the facts of the HTTP reply once its body has been read.
    fn send(
        &self,
        attempt: Attempt<'_>,
        reply: &mut Option<ReplyFacts>,
    ) -> Result<Response, ProviderError> {
        // The name is looked up before anything else, so a name that does not resolve is reported as such and no sign-in
        // is read for a call that cannot reach the host.
        self.resolve_before_send(LOOKUP_LIMIT)?;
        let request = attempt.request();
        // The secret is read for this attempt, so an `ant` token that expired since the last attempt is replaced. A
        // secret that cannot be read sends nothing, and is not retried.
        let signed =
            self.credential
                .for_attempt()
                .map_err(|error| ProviderError::CredentialUnreadable {
                    message: error.to_string(),
                })?;
        let (header, value) = signed.header();
        let secret = signed.text();
        let mut response = self
            .agent
            .post(&format!("{}/v1/messages", self.endpoint.origin()))
            .header(header, value.as_str())
            .header("anthropic-version", API_VERSION)
            .header("content-type", "application/json")
            .send(attempt.body())
            .map_err(transport_error)?;
        // The status is read before the body, so a cut or oversized body keeps the status and its billing rule.
        let status = response.status().as_u16();
        let request_id = response
            .headers()
            .get("request-id")
            .map(|value| value.to_str().unwrap_or("").to_owned());
        let event_stream = stream::is_event_stream(
            response
                .headers()
                .get("content-type")
                .and_then(|value| value.to_str().ok()),
        );
        let retry_after = response
            .headers()
            .get("retry-after")
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.trim().parse::<u64>().ok())
            .map(Duration::from_secs);
        // The body is read whole, or as far as the read got, and its facts are set before the reply is classified.
        let mut body = Vec::new();
        let read = response
            .body_mut()
            .with_config()
            .limit(MAX_REPLY_BYTES)
            .reader()
            .read_to_end(&mut body)
            .map_err(ureq::Error::from);
        let facts = ReplyFacts::new(request_id.as_deref(), &body, secret);
        *reply = Some(facts.clone());
        match (status, read) {
            (200, Ok(_)) if event_stream => stream::assemble(&body, secret).and_then(|message| {
                reply::success(&message, request.schema.is_some(), &facts, secret)
            }),
            (200, Ok(_)) => Err(ProviderError::Malformed {
                reason: stream::NOT_EVENT_STREAM,
                usage: None,
                model: None,
            }),
            // A read that failed or timed out leaves the bytes it got, which are judged as a stream. A stream that stopped is
            // judged, and a reason the bytes hold is reported. A stream that had not stopped keeps the read's own error. A
            // body over the limit is refused.
            (200, Err(error))
                if event_stream && !matches!(error, ureq::Error::BodyExceedsLimit(_)) =>
            {
                match stream::assemble(stream::read_prefix(&body), secret) {
                    Ok(message) => {
                        reply::success(&message, request.schema.is_some(), &facts, secret)
                    }
                    Err(reason) if stream::merely_unstopped(&reason) => Err(body_error(error)),
                    Err(reason) => Err(reason),
                }
            }
            (200, Err(error)) => Err(body_error(error)),
            (_, _) => Err(reply::failure(status, &body, retry_after, secret)),
        }
    }
}

fn message_value(message: &Message) -> Value {
    let role = match message.role {
        Role::User => "user",
        Role::Assistant => "assistant",
    };
    json!({ "role": role, "content": message.content() })
}

/// Connection failures, each with its fixed phrase. `before_send` is true only where the failure is known to come before
/// any request byte: a name that does not resolve, a lookup that times out, a refused connection, and `ConnectionFailed`.
/// An unreachable host or network, and `AddrNotAvailable`, are not known to be before the send, because their error kinds
/// do not say whether a request byte was written, so they are charged the worst case. Everything else is too.
fn transport_error(error: ureq::Error) -> ProviderError {
    let (before_send, message) = match error {
        ureq::Error::Timeout(_) => return ProviderError::Timeout,
        ureq::Error::HostNotFound => (true, NAME_NOT_RESOLVED),
        ureq::Error::ConnectionFailed => (true, CONNECTION_FAILED),
        ureq::Error::Io(io) => match io.kind() {
            // ECONNREFUSED is set only while connecting (SYN_SENT), so a write or read on an established socket never
            // returns it: a refused connection left no request byte.
            ErrorKind::ConnectionRefused => (true, REFUSED),
            // EADDRNOTAVAIL can come from a write (macOS returns it on output), so the phase is not known.
            ErrorKind::AddrNotAvailable => (false, CONNECTION_FAILED),
            ErrorKind::HostUnreachable | ErrorKind::NetworkUnreachable | ErrorKind::NetworkDown => {
                (false, UNREACHABLE)
            }
            ErrorKind::TimedOut | ErrorKind::WouldBlock => (false, TIMED_OUT),
            ErrorKind::InvalidData => (false, TLS_FAILED),
            ErrorKind::ConnectionReset
            | ErrorKind::BrokenPipe
            | ErrorKind::UnexpectedEof
            | ErrorKind::ConnectionAborted
            | ErrorKind::NotConnected => (false, RESET_OR_CLOSED),
            _ => (false, CONNECTION_FAILED),
        },
        ureq::Error::Tls(_) | ureq::Error::Pem(_) | ureq::Error::Rustls(_) => (false, TLS_FAILED),
        ureq::Error::Protocol(_) | ureq::Error::LargeResponseHeader(..) => (false, NOT_HTTP),
        _ => (false, CONNECTION_FAILED),
    };
    ProviderError::Transport {
        before_send,
        message,
    }
}

/// Failures while reading a 200 reply. A reply that stops early is malformed, and its cost is unknown.
fn body_error(error: ureq::Error) -> ProviderError {
    match error {
        ureq::Error::Timeout(_) => ProviderError::Timeout,
        ureq::Error::BodyExceedsLimit(_) => ProviderError::Malformed {
            reason: "the reply is larger than the limit",
            usage: None,
            model: None,
        },
        _ => ProviderError::Malformed {
            reason: "the reply was cut short",
            usage: None,
            model: None,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io;
    use std::sync::{Arc, Mutex, mpsc};

    fn io_error(kind: ErrorKind) -> ureq::Error {
        ureq::Error::Io(io::Error::from(kind))
    }

    fn provider_resolving(resolve: Resolve) -> ClaudeProvider {
        let endpoint = Endpoint::parse("https://api.invalid").expect("the origin parses");
        let key = ApiKey::new("sk-ant-api03-FAKE-TEST-KEY-0123456789")
            .expect("the key has the key shape");
        let mut provider =
            ClaudeProvider::build(Credential::ApiKey(key), endpoint, DEFAULT_TIMEOUT);
        provider.resolve = resolve;
        provider
    }

    #[test]
    fn a_name_with_an_address_passes_the_lookup() {
        let provider = provider_resolving(Arc::new(|_: &str, _: u16| true));
        assert_eq!(provider.resolve_before_send(LOOKUP_LIMIT), Ok(()));
    }

    #[test]
    fn a_name_without_an_address_gives_the_name_phrase_before_any_send() {
        // `.invalid` names should not resolve. This resolver answers as a sane one would, so the mapping is tested without DNS.
        let provider =
            provider_resolving(Arc::new(|host: &str, _: u16| !host.ends_with(".invalid")));
        assert_eq!(
            provider.resolve_before_send(LOOKUP_LIMIT),
            Err(ProviderError::Transport {
                before_send: true,
                message: NAME_NOT_RESOLVED,
            })
        );
    }

    #[test]
    fn a_lookup_that_does_not_finish_gives_the_timed_out_phrase_before_any_send() {
        // The resolver waits until the test releases it, after the lookup has timed out, so the outcome does not race.
        let (release, gate) = mpsc::channel::<()>();
        let gate = Mutex::new(gate);
        let provider = provider_resolving(Arc::new(move |_: &str, _: u16| {
            let _ = gate.lock().expect("the gate").recv();
            true
        }));
        assert_eq!(
            provider.resolve_before_send(Duration::from_millis(10)),
            Err(ProviderError::Transport {
                before_send: true,
                message: NAME_LOOKUP_TIMED_OUT,
            })
        );
        let _ = release.send(());
    }

    /// Every transport phrase, the error that gives it, and whether the failure is known to have left no request byte.
    /// An unreachable host or network and `AddrNotAvailable` are `false`, because their error kinds do not show that no
    /// request byte was written.
    #[test]
    fn each_connection_failure_gives_its_phrase_and_its_before_send_class() {
        let cases: Vec<(ureq::Error, bool, &str)> = vec![
            (
                ureq::Error::HostNotFound,
                true,
                "the name could not be resolved",
            ),
            (
                io_error(ErrorKind::ConnectionRefused),
                true,
                "the connection was refused",
            ),
            (
                io_error(ErrorKind::HostUnreachable),
                false,
                "the host or network was unreachable",
            ),
            (
                io_error(ErrorKind::NetworkUnreachable),
                false,
                "the host or network was unreachable",
            ),
            (
                io_error(ErrorKind::NetworkDown),
                false,
                "the host or network was unreachable",
            ),
            (ureq::Error::ConnectionFailed, true, "the connection failed"),
            (
                io_error(ErrorKind::AddrNotAvailable),
                false,
                "the connection failed",
            ),
            (
                io_error(ErrorKind::NotConnected),
                false,
                "the connection was reset or closed",
            ),
            (
                io_error(ErrorKind::InvalidData),
                false,
                "the TLS handshake failed",
            ),
            (
                ureq::Error::Tls("a bad certificate"),
                false,
                "the TLS handshake failed",
            ),
            (
                io_error(ErrorKind::ConnectionReset),
                false,
                "the connection was reset or closed",
            ),
            (
                io_error(ErrorKind::BrokenPipe),
                false,
                "the connection was reset or closed",
            ),
            (
                io_error(ErrorKind::UnexpectedEof),
                false,
                "the connection was reset or closed",
            ),
            (
                io_error(ErrorKind::ConnectionAborted),
                false,
                "the connection was reset or closed",
            ),
            (
                ureq::Error::LargeResponseHeader(2, 1),
                false,
                "the reply was not valid HTTP",
            ),
            (
                io_error(ErrorKind::TimedOut),
                false,
                "the connection timed out",
            ),
            (
                io_error(ErrorKind::WouldBlock),
                false,
                "the connection timed out",
            ),
            (
                ureq::Error::BodyExceedsLimit(1),
                false,
                "the connection failed",
            ),
        ];
        for (error, before_send, message) in cases {
            let described = format!("{error:?}");
            assert_eq!(
                transport_error(error),
                ProviderError::Transport {
                    before_send,
                    message,
                },
                "{described}"
            );
        }
    }
}
