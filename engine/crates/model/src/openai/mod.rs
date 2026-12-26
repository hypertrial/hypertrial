//! The OpenAI provider: the Responses API over HTTPS. One streamed request per attempt, at reasoning effort `xhigh`, with
//! `store` off and the default service tier. The endpoint, the transport, the event-stream framing and the scrubbing are
//! shared with the Claude provider (`common`). What the last reply said about itself is kept in a [`DiagnosticsHandle`],
//! whatever the reply's result was, so a caller can print it after a refusal too.

mod reply;
mod stream;
mod strict_schema;

#[cfg(feature = "loopback-test")]
use crate::common::ConfigError;
use crate::common::endpoint::{Endpoint, Resolve, system_resolve};
use crate::common::framing;
use crate::common::transport::{
    LOOKUP_LIMIT, agent, body_error, resolve_before_send, transport_error,
};
use crate::credentials::OpenAiKey;
use crate::provider::{Attempt, Failure, Provider, ProviderError, ReplyFacts, identifier};
use crate::request::{Request, Role};
use crate::response::Response;
use serde_json::{Map, Value, json};
use std::io::Read;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;
use zeroize::Zeroizing;

/// The OpenAI API base URL. The production provider sends the key only here.
pub const OPENAI_BASE_URL: &str = "https://api.openai.com";
/// The path of the Responses API.
const RESPONSES_PATH: &str = "/v1/responses";
/// The longest one attempt may take, before the name lookup is added to it.
const DEFAULT_TIMEOUT: Duration = Duration::from_secs(900);
/// The largest reply read, which is the raw event stream of a long answer.
const MAX_REPLY_BYTES: u64 = 32 * 1024 * 1024;
/// Added to the request's output limit. Reasoning tokens count toward the output limit, and the answer needs room after
/// them, so the provider sends this much more than the request asks for.
const REASONING_ALLOWANCE: u64 = 24_576;
/// The reasoning effort of every request.
const EFFORT: &str = "xhigh";
/// The reasoning effort every OpenAI request asks for, as the one-shot reader states it in its output.
pub const REASONING_EFFORT: &str = EFFORT;

/// What the provider's last reply said about itself. Each text is under the identifier rule, or `invalid`. It is reset
/// at the start of each attempt, so it describes the last reply read, whatever its result was.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Diagnostics {
    model: Option<String>,
    service_tier: Option<String>,
    status: Option<String>,
    reasoning_tokens: Option<u64>,
    content_type: Option<String>,
    http_status: Option<u16>,
    error_type: Option<String>,
    error_code: Option<String>,
}

/// Encodes the exact request body without credentials or a network connection.
pub fn encode_openai(request: &Request) -> Result<Vec<u8>, ProviderError> {
    let schema = request
        .schema
        .as_ref()
        .map(|schema| {
            let sent = crate::schema::strip_unsupported(schema);
            strict_schema::check(&sent)
                .map(|()| sent)
                .map_err(|reason| ProviderError::InvalidRequest {
                    status: None,
                    message: reason.to_owned(),
                })
        })
        .transpose()?;
    let mut input = Vec::new();
    if !request.system.is_empty() {
        input.push(json!({ "role": "developer", "content": request.system }));
    }
    for message in &request.messages {
        let role = match message.role {
            Role::User => "user",
            Role::Assistant => "assistant",
        };
        input.push(json!({ "role": role, "content": message.content() }));
    }
    let mut body = json!({
        "input": input,
        "max_output_tokens": u64::from(request.max_output_tokens).saturating_add(REASONING_ALLOWANCE),
        "model": request.model.as_str(),
        "prompt_cache_options": { "mode": "explicit" },
        "reasoning": { "effort": EFFORT },
        "service_tier": "default",
        "store": false,
        "stream": true,
    });
    if let Some(schema) = schema {
        body["text"] = json!({
            "format": { "type": "json_schema", "name": "answer", "strict": true, "schema": schema },
        });
    }
    serde_json::to_vec(&body).map_err(|_| ProviderError::InvalidRequest {
        status: None,
        message: "the request cannot be encoded".to_owned(),
    })
}

impl Diagnostics {
    /// The model the reply named.
    pub fn model(&self) -> Option<&str> {
        self.model.as_deref()
    }

    /// The service tier the reply reports.
    pub fn service_tier(&self) -> Option<&str> {
        self.service_tier.as_deref()
    }

    /// The status of the final response: `completed`, `incomplete` or `failed`.
    pub fn status(&self) -> Option<&str> {
        self.status.as_deref()
    }

    /// The reasoning tokens the reply billed. They are part of its output tokens.
    pub fn reasoning_tokens(&self) -> Option<u64> {
        self.reasoning_tokens
    }

    /// The media type of the reply, without its parameters. `/` and `+` are allowed in it.
    pub fn content_type(&self) -> Option<&str> {
        self.content_type.as_deref()
    }

    /// The HTTP status of the reply.
    pub fn http_status(&self) -> Option<u16> {
        self.http_status
    }

    /// The `error.type` of an error reply, under the identifier rule. `None` for a reply that is not an error, or whose
    /// body has no such field.
    pub fn error_type(&self) -> Option<&str> {
        self.error_type.as_deref()
    }

    /// The `error.code` of an error reply, under the identifier rule. `None` for a reply that is not an error, or whose
    /// body has no such field.
    pub fn error_code(&self) -> Option<&str> {
        self.error_code.as_deref()
    }
}

/// A shared view of a provider's diagnostics. Take it from [`OpenAiProvider::diagnostics`] before the provider is given
/// to a gateway, which owns the provider from then on.
#[derive(Debug, Clone, Default)]
pub struct DiagnosticsHandle(Arc<Mutex<Diagnostics>>);

impl DiagnosticsHandle {
    /// The diagnostics of the last reply the provider read.
    pub fn last(&self) -> Diagnostics {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    fn update(&self, change: impl FnOnce(&mut Diagnostics)) {
        change(&mut self.0.lock().unwrap_or_else(PoisonError::into_inner));
    }
}

/// The OpenAI Responses API, over HTTPS.
pub struct OpenAiProvider {
    key: OpenAiKey,
    endpoint: Endpoint,
    timeout: Duration,
    agent: ureq::Agent,
    resolve: Resolve,
    diagnostics: DiagnosticsHandle,
}

impl OpenAiProvider {
    /// A provider for the OpenAI API at `https://api.openai.com`, signed with `key`, with a 900-second limit on the send
    /// and the reply of each attempt.
    pub fn new(key: OpenAiKey) -> Self {
        Self::build(
            key,
            Endpoint::parse(OPENAI_BASE_URL).expect("the production origin parses"),
            DEFAULT_TIMEOUT,
        )
    }

    /// A provider for a loopback stub server, such as `http://127.0.0.1:9000`. It exists for tests, and it is compiled
    /// only with the `loopback-test` feature. It refuses any host other than `127.0.0.1`, `::1`, `localhost` or a name
    /// under `.invalid`, so the key should not leave the machine through it.
    #[cfg(feature = "loopback-test")]
    pub fn with_loopback_base_url_for_tests(
        key: OpenAiKey,
        base_url: &str,
    ) -> Result<Self, ConfigError> {
        let endpoint = Endpoint::parse(base_url).map_err(|_| ConfigError {
            provider: "OpenAI",
            reason: "the base URL is not an http or https origin",
        })?;
        if !endpoint.is_test_destination() {
            return Err(ConfigError {
                provider: "OpenAI",
                reason: "the test base URL must name 127.0.0.1, ::1, localhost or a name under .invalid",
            });
        }
        Ok(Self::build(key, endpoint, DEFAULT_TIMEOUT))
    }

    /// The same provider with another limit on the send and the reply of each attempt. The whole attempt is bounded by
    /// `time_limit()`, which adds the name lookup.
    pub fn with_timeout(self, timeout: Duration) -> Self {
        Self {
            timeout,
            agent: agent(timeout),
            ..self
        }
    }

    /// A shared view of what the last reply said. Take it before the provider is given to a gateway.
    pub fn diagnostics(&self) -> DiagnosticsHandle {
        self.diagnostics.clone()
    }

    fn build(key: OpenAiKey, endpoint: Endpoint, timeout: Duration) -> Self {
        Self {
            key,
            endpoint,
            timeout,
            agent: agent(timeout),
            resolve: system_resolve(),
            diagnostics: DiagnosticsHandle::default(),
        }
    }

    /// Records what a reply's final response says about itself. The texts are under the identifier rule.
    fn record(&self, response: &Map<String, Value>, key: &str) {
        let text = |name: &str| {
            response
                .get(name)
                .and_then(Value::as_str)
                .map(|text| identifier(text, key))
        };
        let reasoning = response
            .get("usage")
            .and_then(|usage| usage.get("output_tokens_details"))
            .and_then(|details| details.get("reasoning_tokens"))
            .and_then(Value::as_u64);
        self.diagnostics.update(|diagnostics| {
            diagnostics.model = text("model");
            diagnostics.service_tier = text("service_tier");
            diagnostics.status = text("status");
            diagnostics.reasoning_tokens = reasoning;
        });
    }
}

impl std::fmt::Debug for OpenAiProvider {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OpenAiProvider")
            .field("endpoint", &self.endpoint.destination())
            .field("timeout", &self.timeout)
            .field("key", &self.key)
            .finish_non_exhaustive()
    }
}

impl Provider for OpenAiProvider {
    fn name(&self) -> &str {
        "openai"
    }

    fn destination(&self) -> String {
        self.endpoint.destination()
    }

    fn time_limit(&self) -> Duration {
        // An attempt may first look up the name, which is counted with the request's time.
        self.timeout.saturating_add(LOOKUP_LIMIT)
    }

    fn max_output_tokens(&self, request: &Request) -> u64 {
        u64::from(request.max_output_tokens).saturating_add(REASONING_ALLOWANCE)
    }

    fn encode(&self, request: &Request) -> Result<Vec<u8>, ProviderError> {
        encode_openai(request)
    }

    fn exchange(&self, attempt: Attempt<'_>) -> Result<Response, Box<Failure>> {
        self.diagnostics
            .update(|diagnostics| *diagnostics = Diagnostics::default());
        // `send` sets the facts of the HTTP reply as soon as the body is read, so they are kept on every outcome that read
        // one. A failure before the reply leaves them unset.
        let mut reply = None;
        self.send(attempt, &mut reply)
            .map_err(|error| Box::new(Failure { error, reply }))
    }
}

impl OpenAiProvider {
    /// One attempt. `reply` receives the facts of the HTTP reply once its body has been read.
    fn send(
        &self,
        attempt: Attempt<'_>,
        reply: &mut Option<ReplyFacts>,
    ) -> Result<Response, ProviderError> {
        resolve_before_send(&self.endpoint, &self.resolve, LOOKUP_LIMIT)?;
        let request = attempt.request();
        let secret = self.key.expose();
        let bearer = Zeroizing::new(format!("Bearer {secret}"));
        let mut response = self
            .agent
            .post(&format!("{}{RESPONSES_PATH}", self.endpoint.origin()))
            .header("authorization", bearer.as_str())
            .header("content-type", "application/json")
            .send(attempt.body())
            .map_err(transport_error)?;
        // The status is read before the body, so a cut or oversized body keeps the status and its billing rule.
        let status = response.status().as_u16();
        let request_id = header_text(&response, "x-request-id");
        let content_type = header_text(&response, "content-type");
        let event_stream = framing::is_event_stream(content_type.as_deref());
        let retry_after = retry_after(&response);
        let retry_refused =
            header_text(&response, "x-should-retry").is_some_and(|value| value.trim() == "false");
        self.diagnostics.update(|diagnostics| {
            diagnostics.http_status = Some(status);
            diagnostics.error_type = None;
            diagnostics.error_code = None;
            diagnostics.content_type = content_type
                .as_deref()
                .map(|value| media_type(value, secret));
        });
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
        let structured = request.schema.is_some();
        if status != 200 {
            let (error_type, error_code) = reply::error_identifiers(&body, secret);
            self.diagnostics.update(|diagnostics| {
                diagnostics.error_type = error_type;
                diagnostics.error_code = error_code;
            });
        }
        match (status, read) {
            (200, Ok(_)) if event_stream => {
                let terminal = stream::assemble(&body, secret)?;
                self.record(&terminal.response, secret);
                reply::judge(&terminal, structured, &facts, secret)
            }
            (200, Ok(_)) => Err(framing::malformed(framing::NOT_EVENT_STREAM)),
            // A read that failed or timed out leaves the bytes it got, which are judged as a stream. A stream that stopped
            // is judged, and a reason the bytes hold is reported. A stream that had not stopped keeps the read's own error.
            // A body over the limit is refused.
            (200, Err(error))
                if event_stream && !matches!(error, ureq::Error::BodyExceedsLimit(_)) =>
            {
                match stream::assemble(framing::read_prefix(&body), secret) {
                    Ok(terminal) => {
                        self.record(&terminal.response, secret);
                        reply::judge(&terminal, structured, &facts, secret)
                    }
                    Err(reason) if framing::merely_unstopped(&reason) => Err(body_error(error)),
                    Err(reason) => Err(reason),
                }
            }
            (200, Err(error)) => Err(body_error(error)),
            (_, _) => Err(reply::failure(
                status,
                &body,
                retry_after,
                retry_refused,
                secret,
            )),
        }
    }
}

/// The value of a response header, when the header is present. A value that is not text is the empty string, so an
/// identifier made from it reads as `invalid`, as the Claude provider's request id does, rather than as absent.
fn header_text(response: &ureq::http::Response<ureq::Body>, name: &str) -> Option<String> {
    response.headers().get(name).map(header_value_text)
}

fn header_value_text(value: &ureq::http::HeaderValue) -> String {
    value.to_str().unwrap_or("").to_owned()
}

/// The wait the provider asks for: `retry-after-ms` in milliseconds, else `retry-after` in whole seconds.
fn retry_after(response: &ureq::http::Response<ureq::Body>) -> Option<Duration> {
    let millis =
        header_text(response, "retry-after-ms").and_then(|value| value.trim().parse::<u64>().ok());
    millis.map(Duration::from_millis).or_else(|| {
        header_text(response, "retry-after")
            .and_then(|value| value.trim().parse::<u64>().ok())
            .map(Duration::from_secs)
    })
}

/// The media type of a content type, without its parameters. `/` and `+` are allowed in it, as well as the identifier
/// characters, and anything else is `invalid`.
fn media_type(content_type: &str, key: &str) -> String {
    let media = content_type.split(';').next().unwrap_or_default().trim();
    crate::provider::identifier_with(media, key, b"/+")
}

#[cfg(test)]
mod tests {
    use super::header_value_text;
    use crate::provider::RequestId;
    use ureq::http::HeaderValue;

    #[test]
    fn a_request_id_that_is_not_text_is_recorded_as_invalid_not_dropped() {
        let raw = HeaderValue::from_bytes(b"req-\xff").expect("the bytes are a valid header value");
        assert_eq!(header_value_text(&raw), "");
        let recorded = RequestId::new(
            &header_value_text(&raw),
            "sk-FAKE-NOT-IN-ANY-OUTPUT-0123456789",
        );
        assert_eq!(recorded.as_str(), "invalid");
        let text = HeaderValue::from_static("req_123");
        assert_eq!(header_value_text(&text), "req_123");
    }
}
