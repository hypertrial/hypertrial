//! The Claude provider: the Anthropic Messages API over HTTPS. One request per attempt, no tools, no streaming.
//!
//! The request shape follows v1's `agent_claude.py`: a `system` string, a user message, and `output_config.format` for
//! a JSON Schema. Unlike v1, extended thinking and effort are not sent, and the transport is `ureq` rather than the
//! Python SDK.

mod reply;

use crate::credentials::ApiKey;
use crate::provider::{Attempt, Provider, ProviderError};
use crate::request::{Message, Request, Role};
use crate::response::Response;
use serde_json::{Value, json};
use std::fmt;
use std::io::ErrorKind;
use std::time::Duration;
use ureq::http::HeaderValue;

/// The Anthropic API base URL.
pub const ANTHROPIC_BASE_URL: &str = "https://api.anthropic.com";
/// The API version header, which Anthropic requires on every request.
const API_VERSION: &str = "2023-06-01";
const DEFAULT_TIMEOUT: Duration = Duration::from_secs(300);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(30);
/// The largest reply read. A reply to the largest permitted output is far smaller.
const MAX_REPLY_BYTES: u64 = 8 * 1024 * 1024;
/// Schema keywords the Messages API rejects. They are removed wherever they occur, as v1 does; the caller's own
/// validation still checks the answer, and the request digest records what was sent.
const UNSUPPORTED_SCHEMA_KEYS: [&str; 7] = [
    "minLength",
    "maxLength",
    "minItems",
    "maxItems",
    "minimum",
    "maximum",
    "multipleOf",
];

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
    key: ApiKey,
    messages_url: String,
    timeout: Duration,
    agent: ureq::Agent,
}

impl ClaudeProvider {
    /// A provider for the Anthropic API, with a 300-second limit per attempt.
    pub fn new(key: ApiKey) -> Self {
        Self::build(
            key,
            format!("{ANTHROPIC_BASE_URL}/v1/messages"),
            DEFAULT_TIMEOUT,
        )
    }

    /// A provider for the API at `base_url`. An `https://` base is accepted. An `http://` base is accepted only for
    /// `127.0.0.1` or `localhost`, so the key never travels in plain text to another host.
    pub fn with_base_url(key: ApiKey, base_url: &str) -> Result<Self, ConfigError> {
        let base = base_url.trim_end_matches('/');
        if !endpoint_allowed(base) {
            return Err(ConfigError {
                reason: "the base URL must be https, or http to 127.0.0.1 or localhost",
            });
        }
        Ok(Self::build(
            key,
            format!("{base}/v1/messages"),
            DEFAULT_TIMEOUT,
        ))
    }

    /// The same provider with another limit per attempt. The limit covers the whole attempt, reply included.
    pub fn with_timeout(self, timeout: Duration) -> Self {
        Self::build(self.key, self.messages_url, timeout)
    }

    fn build(key: ApiKey, messages_url: String, timeout: Duration) -> Self {
        let config = ureq::Agent::config_builder()
            .timeout_global(Some(timeout))
            .timeout_connect(Some(CONNECT_TIMEOUT.min(timeout)))
            // A redirect would resend the key elsewhere, so a redirect is returned as a status and not followed.
            .max_redirects(0)
            .max_redirects_will_error(false)
            // Error statuses come back as replies, so their bodies can be read and classified.
            .http_status_as_error(false)
            .user_agent("hypertrial-model")
            .build();
        Self {
            key,
            messages_url,
            timeout,
            agent: ureq::Agent::new_with_config(config),
        }
    }
}

fn endpoint_allowed(base: &str) -> bool {
    if let Some(rest) = base.strip_prefix("https://") {
        return !rest.is_empty() && !rest.starts_with('/');
    }
    ["http://127.0.0.1", "http://localhost"]
        .iter()
        .any(|loopback| {
            base.strip_prefix(loopback).is_some_and(|rest| {
                rest.is_empty() || rest.starts_with(':') || rest.starts_with('/')
            })
        })
}

impl fmt::Debug for ClaudeProvider {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ClaudeProvider")
            .field("messages_url", &self.messages_url)
            .field("timeout", &self.timeout)
            .field("key", &self.key)
            .finish_non_exhaustive()
    }
}

impl Provider for ClaudeProvider {
    fn name(&self) -> &str {
        "anthropic"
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
                "format": { "type": "json_schema", "schema": supported_schema(schema) },
            });
        }
        serde_json::to_vec(&body).map_err(|_| ProviderError::InvalidRequest {
            status: None,
            message: "the request cannot be encoded".to_owned(),
        })
    }

    fn exchange(&self, attempt: Attempt<'_>) -> Result<Response, ProviderError> {
        let request = attempt.request();
        let mut response = self
            .agent
            .post(&self.messages_url)
            .header("x-api-key", self.key.expose())
            .header("anthropic-version", API_VERSION)
            .header("content-type", "application/json")
            .send(attempt.body())
            .map_err(transport_error)?;
        let status = response.status().as_u16();
        let request_id = text_header(response.headers().get("request-id"));
        let retry_after = response
            .headers()
            .get("retry-after")
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.trim().parse::<u64>().ok())
            .map(Duration::from_secs);
        let body = response
            .body_mut()
            .with_config()
            .limit(MAX_REPLY_BYTES)
            .read_to_vec()
            .map_err(body_error)?;
        if status == 200 {
            reply::success(
                &body,
                request.model.as_str(),
                request.schema.is_some(),
                request_id,
            )
        } else {
            Err(reply::failure(
                status,
                &body,
                retry_after,
                self.key.expose(),
            ))
        }
    }
}

fn message_value(message: &Message) -> Value {
    let role = match message.role {
        Role::User => "user",
        Role::Assistant => "assistant",
    };
    json!({ "role": role, "content": message.content })
}

/// The schema with the unsupported keywords removed. The result is what the request sends.
fn supported_schema(node: &Value) -> Value {
    match node {
        Value::Object(map) => Value::Object(
            map.iter()
                .filter(|(key, _)| !UNSUPPORTED_SCHEMA_KEYS.contains(&key.as_str()))
                .map(|(key, value)| (key.clone(), supported_schema(value)))
                .collect(),
        ),
        Value::Array(items) => Value::Array(items.iter().map(supported_schema).collect()),
        other => other.clone(),
    }
}

/// A header value kept only when it is short visible ASCII. Anything else is not a request id.
fn text_header(value: Option<&HeaderValue>) -> Option<String> {
    let text = value?.to_str().ok()?;
    let plausible =
        !text.is_empty() && text.len() <= 256 && text.bytes().all(|b| b.is_ascii_graphic());
    plausible.then(|| text.to_owned())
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

/// Failures while reading the reply. A reply that stops early is malformed, and its cost is unknown.
fn body_error(error: ureq::Error) -> ProviderError {
    match error {
        ureq::Error::Timeout(_) => ProviderError::Timeout,
        ureq::Error::BodyExceedsLimit(_) => ProviderError::Malformed {
            reason: "the reply is larger than the limit",
            usage: None,
        },
        _ => ProviderError::Malformed {
            reason: "the reply was cut short",
            usage: None,
        },
    }
}
