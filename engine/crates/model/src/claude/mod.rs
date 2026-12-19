//! The Claude provider: the Anthropic Messages API over HTTPS. One request per attempt, no tools, no streaming.
//!
//! The request shape follows v1's `agent_claude.py`: a `system` string, a user message, and `output_config.format` for
//! a JSON Schema. Unlike v1, extended thinking and effort are not sent, and the transport is `ureq` rather than the
//! Python SDK.

mod endpoint;
mod reply;

use crate::credentials::{ApiKey, Credential};
use crate::provider::{Attempt, Provider, ProviderError};
use crate::request::{Message, Request, Role};
use crate::response::Response;
use crate::schema;
use endpoint::Endpoint;
use serde_json::{Value, json};
use std::fmt;
use std::io::ErrorKind;
use std::time::Duration;
use ureq::http::HeaderValue;

/// The Anthropic API base URL. The production provider sends the key only here.
pub const ANTHROPIC_BASE_URL: &str = "https://api.anthropic.com";
/// The API version header, which Anthropic requires on every request.
const API_VERSION: &str = "2023-06-01";
const DEFAULT_TIMEOUT: Duration = Duration::from_secs(300);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(30);
/// The largest reply read. A reply to the largest permitted output is far smaller.
const MAX_REPLY_BYTES: u64 = 8 * 1024 * 1024;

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
}

impl ClaudeProvider {
    /// A provider for the Anthropic API at `https://api.anthropic.com`, signed with `key`, with a 300-second limit per
    /// attempt.
    pub fn new(key: ApiKey) -> Self {
        Self::with_credential(Credential::ApiKey(key))
    }

    /// A provider for the Anthropic API at `https://api.anthropic.com`, signed with `credential`, with a 300-second limit
    /// per attempt.
    pub fn with_credential(credential: Credential) -> Self {
        Self::build(
            credential,
            Endpoint::parse(ANTHROPIC_BASE_URL).expect("the production origin parses"),
            DEFAULT_TIMEOUT,
        )
    }

    /// A provider for a loopback stub server, such as `http://127.0.0.1:9000`. This exists for tests, and it is compiled
    /// only with the `loopback-test` feature, which only this crate's own dev-dependency enables. It refuses any host
    /// other than `127.0.0.1`, `::1` or `localhost`, so the key cannot leave the machine through it.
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
        if !endpoint.is_loopback() {
            return Err(ConfigError {
                reason: "the test base URL must name 127.0.0.1, ::1 or localhost",
            });
        }
        Ok(Self::build(credential, endpoint, DEFAULT_TIMEOUT))
    }

    /// The same provider with another limit per attempt. The limit covers the whole attempt, reply included.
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
        }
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
        // An attempt may first wait for the sign-in to answer, so its limit is counted with the request's.
        self.timeout.saturating_add(self.credential.sign_in_limit())
    }

    fn encode(&self, request: &Request) -> Result<Vec<u8>, ProviderError> {
        let messages: Vec<Value> = request.messages.iter().map(message_value).collect();
        let mut body = json!({
            "model": request.model.as_str(),
            "max_tokens": request.max_output_tokens,
            "messages": messages,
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

    fn exchange(&self, attempt: Attempt<'_>) -> Result<Response, ProviderError> {
        let request = attempt.request();
        // The secret is read for this attempt, so an `ant` token that expired since the last attempt is replaced. A
        // secret that cannot be read sends nothing, and is not retried.
        let signed =
            self.credential
                .for_attempt()
                .map_err(|error| ProviderError::InvalidRequest {
                    status: None,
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
        let request_id = request_id(response.headers().get("request-id"), secret);
        let retry_after = response
            .headers()
            .get("retry-after")
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.trim().parse::<u64>().ok())
            .map(Duration::from_secs);
        let read = response
            .body_mut()
            .with_config()
            .limit(MAX_REPLY_BYTES)
            .read_to_vec();
        match (status, read) {
            (200, Ok(body)) => reply::success(&body, request.schema.is_some(), request_id, secret),
            (200, Err(error)) => Err(body_error(error)),
            (_, Ok(body)) => Err(reply::failure(status, &body, retry_after, secret)),
            (_, Err(_)) => Err(reply::failure(status, &[], retry_after, secret)),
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

/// The request id, kept only when it is at most 128 characters of ASCII letters, digits, `_`, `-`, `.` and `:`, and does
/// not contain the key or the `sk-ant-` prefix. Anything else is recorded as `invalid`, so no header value reaches the log
/// as written.
fn request_id(value: Option<&HeaderValue>, key: &str) -> Option<String> {
    value.map(|value| reply::identifier(value.to_str().unwrap_or(""), key))
}

/// Connection failures. Only a refused connection or a failed name lookup is known to have sent nothing.
fn transport_error(error: ureq::Error) -> ProviderError {
    match error {
        ureq::Error::Timeout(_) => ProviderError::Timeout,
        ureq::Error::HostNotFound | ureq::Error::ConnectionFailed => ProviderError::Transport {
            before_send: true,
            message: "the connection could not be opened",
        },
        ureq::Error::Io(io)
            if matches!(
                io.kind(),
                ErrorKind::ConnectionRefused | ErrorKind::AddrNotAvailable
            ) =>
        {
            ProviderError::Transport {
                before_send: true,
                message: "the connection was refused",
            }
        }
        _ => ProviderError::Transport {
            before_send: false,
            message: "the connection failed",
        },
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
