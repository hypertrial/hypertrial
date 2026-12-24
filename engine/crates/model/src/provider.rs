//! The provider interface and the errors a provider returns.

use crate::request::Request;
use crate::response::{Response, Usage};
use hypertrial_contracts::Digest;
use std::fmt;
use std::time::Duration;

/// A model provider. It encodes a request into the exact bytes it sends, and makes one attempt at sending them.
///
/// Callers do not use a provider directly. [`Gateway`](crate::Gateway) checks the allow rule, reserves budget,
/// retries under its policy and writes the transfer log around every [`Attempt`]. An [`Attempt`] has no public
/// constructor, so code outside this crate cannot make one and cannot send without the gateway.
pub trait Provider: Send + Sync {
    /// The provider's name for the transfer log, such as `anthropic`.
    fn name(&self) -> &str;

    /// The host, and port if not the default, that requests are sent to. It is recorded in the transfer log.
    fn destination(&self) -> String {
        String::from("not recorded")
    }

    /// The longest one attempt can take. The gateway counts this against the overall deadline before each attempt.
    fn time_limit(&self) -> Duration {
        Duration::from_secs(300)
    }

    /// The exact bytes that sending `request` would transmit. Equal requests must give equal bytes.
    fn encode(&self, request: &Request) -> Result<Vec<u8>, ProviderError>;

    /// The most output tokens one attempt of `request` may bill. The gateway reserves for this many, and it checks each
    /// reply against it. The default is the request's own limit, which is what the provider bills, so a provider whose
    /// output counts more than the limit (such as reasoning tokens) gives a larger figure here.
    fn max_output_tokens(&self, request: &Request) -> u64 {
        u64::from(request.max_output_tokens)
    }

    /// Makes one attempt at sending `attempt.body()` and parses the reply. It must not retry. A failure says what the HTTP
    /// reply carried, if one arrived, in its [`Failure::reply`], so the transfer log keeps it whatever the outcome.
    fn exchange(&self, attempt: Attempt<'_>) -> Result<Response, Box<Failure>>;
}

/// A failed attempt: the error, and what the HTTP reply carried when one arrived. The `reply` field has no default, so
/// a provider states it for every failure. [`Failure::without_reply`] states that none arrived. It is boxed in the
/// result so that the result stays small.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Failure {
    /// Why the attempt failed.
    pub error: ProviderError,
    /// What the HTTP reply carried, when the provider read one. `None` when no HTTP reply arrived.
    pub reply: Option<ReplyFacts>,
}

impl Failure {
    /// A failure with no HTTP reply: nothing was sent, or the connection failed before a response arrived. Boxed, as
    /// [`Provider::exchange`] returns it.
    pub fn without_reply(error: ProviderError) -> Box<Self> {
        Box::new(Self { error, reply: None })
    }
}

/// A provider's request id, as a response and the transfer log keep it. The only way to make one is [`RequestId::new`],
/// which applies the identifier rule, so a value that is not plausible, or that carries the key, is `invalid`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RequestId(String);

impl RequestId {
    /// The request id of `text`, as the provider sent it. `key` is the secret the attempt was signed with, which an
    /// identifier must not contain.
    pub fn new(text: &str, key: &str) -> Self {
        Self(identifier(text, key))
    }

    /// The identifier, or `invalid`.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// What an HTTP reply carried, as the transfer log records it: the provider's request id when it sent one, and the
/// digest and length of the body bytes received. The fields are private. A value is made by [`ReplyFacts::new`] from a
/// body the provider read, or by `ReplyFacts::of_response` from a response, whose digest and length the provider
/// states.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReplyFacts {
    provider_request_id: Option<RequestId>,
    response_digest: Digest,
    response_bytes: u64,
}

impl ReplyFacts {
    /// The facts of one reply, computed from the body. `request_id` is the value of the request-id header, when the
    /// reply had one; `body` is the body as read, possibly cut short or cut at the read limit; `key` is the secret the
    /// attempt was signed with. The digest and length are those of `body`.
    pub fn new(request_id: Option<&str>, body: &[u8], key: &str) -> Self {
        Self {
            provider_request_id: request_id.map(|text| RequestId::new(text, key)),
            response_digest: Digest::of_bytes(body),
            response_bytes: u64::try_from(body.len()).unwrap_or(u64::MAX),
        }
    }

    /// The facts of an accepted response, as the provider stated them. The gateway records them as given.
    pub(crate) fn of_response(response: &Response) -> Self {
        Self {
            provider_request_id: response.provider_request_id.clone(),
            response_digest: response.response_digest,
            response_bytes: response.response_bytes,
        }
    }

    /// The provider's request id, when it sent one.
    pub fn provider_request_id(&self) -> Option<&RequestId> {
        self.provider_request_id.as_ref()
    }

    /// The SHA-256 of the body bytes.
    pub fn response_digest(&self) -> Digest {
        self.response_digest
    }

    /// The number of body bytes.
    pub fn response_bytes(&self) -> u64 {
        self.response_bytes
    }
}

/// The value used in place of a provider-supplied string that does not match the strict pattern.
pub(crate) const INVALID: &str = "invalid";
/// The prefix every Anthropic API key starts with. Text from a provider is redacted from it, as it is from the key in use.
pub(crate) const SECRET_PREFIX: &str = "sk-ant-";
const IDENTIFIER_LIMIT: usize = 128;

/// Accepts a provider-supplied identifier (request id, message id, model) only when it is short, made of ASCII letters,
/// digits and `_ - . :`, and free of the key and of anything shaped like one. Anything else is replaced by `invalid`.
pub(crate) fn identifier(text: &str, key: &str) -> String {
    identifier_with(text, key, b"")
}

/// [`identifier`], with `extra` allowed as well, such as `/` and `+` in a media type.
pub(crate) fn identifier_with(text: &str, key: &str, extra: &[u8]) -> String {
    let strict = !text.is_empty()
        && text.len() <= IDENTIFIER_LIMIT
        && text.bytes().all(|b| {
            b.is_ascii_alphanumeric()
                || matches!(b, b'_' | b'-' | b'.' | b':')
                || extra.contains(&b)
        })
        && crate::common::scrub::redact_shapes(text) == text
        && (key.is_empty() || !text.contains(key));
    if strict {
        text.to_owned()
    } else {
        INVALID.to_owned()
    }
}

/// One attempt at sending a request. Only the gateway creates one.
#[derive(Clone, Copy)]
pub struct Attempt<'a> {
    request: &'a Request,
    body: &'a [u8],
    number: u32,
}

impl<'a> Attempt<'a> {
    pub(crate) fn new(request: &'a Request, body: &'a [u8], number: u32) -> Self {
        Self {
            request,
            body,
            number,
        }
    }

    /// The request this attempt sends.
    pub fn request(&self) -> &'a Request {
        self.request
    }

    /// The exact bytes to transmit, as returned by [`Provider::encode`].
    pub fn body(&self) -> &'a [u8] {
        self.body
    }

    /// The attempt's number within its call: 1 for the first attempt, 2 for the first retry, and so on.
    pub fn number(&self) -> u32 {
        self.number
    }
}

impl std::fmt::Debug for Attempt<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Attempt")
            .field("number", &self.number)
            .field("body_bytes", &self.body.len())
            .field(
                "body_digest",
                &hypertrial_contracts::Digest::of_bytes(self.body),
            )
            .finish()
    }
}

/// Why a provider call failed. Each variant is treated the same way every time: whether it is retried, and what it
/// is assumed to have cost.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProviderError {
    /// The request could not be encoded, or the provider rejected it (HTTP 400, 404, 413 or 422). Never retried.
    InvalidRequest {
        /// The HTTP status, when the provider answered.
        status: Option<u16>,
        /// The provider's message, scrubbed of the API key and shortened.
        message: String,
    },
    /// The attempt's credential could not be read, so nothing was sent for this attempt. Never retried, and charged
    /// nothing. The message names the cause and holds no secret.
    CredentialUnreadable {
        /// Why the credential could not be read. It names the source or the cause, and holds no secret.
        message: String,
    },
    /// The credential was refused (HTTP 401 or 403). Never retried.
    Auth {
        /// The HTTP status.
        status: u16,
        /// The provider's message, scrubbed of the API key and shortened.
        message: String,
    },
    /// The account is out of credit or at a spending limit (HTTP 429 with a quota code). It is not retried, and it is
    /// charged the worst case, as any other status is until its zero charge is confirmed.
    SpendLimit {
        /// The provider's message, scrubbed of the API key and shortened.
        message: String,
    },
    /// The rate limit was reached (HTTP 429). Retried after `retry_after` when it is within the policy's cap, or
    /// after backoff when the provider gave no hint.
    RateLimited {
        /// The `retry-after` header, in whole seconds, when the provider sent one.
        retry_after: Option<Duration>,
        /// The provider's message, scrubbed of the API key and shortened.
        message: String,
    },
    /// The provider is overloaded or unavailable (HTTP 503 or 529). Retried with backoff.
    Overloaded {
        /// The provider's message, scrubbed of the API key and shortened.
        message: String,
    },
    /// Any other HTTP status. Never retried.
    Api {
        /// The HTTP status.
        status: u16,
        /// The provider's message, scrubbed of the API key and shortened.
        message: String,
    },
    /// The model declined to answer. `usage` is what the refused reply reported, if it could be read.
    Refused {
        /// The usage the reply reported.
        usage: Option<Usage>,
        /// The model the reply named, scrubbed to an identifier or `invalid`.
        model: Option<String>,
    },
    /// The answer reached the output limit before it ended. `usage` is what the reply reported, if readable.
    Truncated {
        /// The usage the reply reported.
        usage: Option<Usage>,
        /// The model the reply named, scrubbed to an identifier or `invalid`.
        model: Option<String>,
    },
    /// The reply cannot be used: not JSON, not the expected shape, from another model, or cut short.
    Malformed {
        /// What was wrong, in a fixed phrase.
        reason: &'static str,
        /// The usage the reply reported, if it could be read.
        usage: Option<Usage>,
        /// The model the reply named, scrubbed to an identifier or `invalid`, if it could be read.
        model: Option<String>,
    },
    /// The attempt exceeded its time limit. Never retried, and assumed to have cost the worst case.
    Timeout,
    /// The connection failed. `before_send` is true only for a failure known to come before any request byte, which is
    /// the only case retried. A failure whose phase is unknown is `false`, and it is charged the worst case.
    Transport {
        /// Whether the failure happened before any request bytes were written.
        before_send: bool,
        /// What failed, in a fixed phrase.
        message: &'static str,
    },
}

impl ProviderError {
    /// The model the reply named, when the error came from a reply that named one.
    pub fn model(&self) -> Option<&str> {
        match self {
            Self::Refused { model, .. }
            | Self::Truncated { model, .. }
            | Self::Malformed { model, .. } => model.as_deref(),
            _ => None,
        }
    }

    /// Whether the provider answered with an HTTP status, as opposed to failing before any request was sent.
    pub fn answered(&self) -> bool {
        matches!(
            self,
            Self::InvalidRequest {
                status: Some(_),
                ..
            } | Self::Auth { .. }
                | Self::RateLimited { .. }
                | Self::Overloaded { .. }
                | Self::Api { .. }
                | Self::SpendLimit { .. }
        )
    }

    /// The usage the reply reported with this error, if it reported any.
    pub fn usage(&self) -> Option<Usage> {
        match self {
            Self::Refused { usage, .. }
            | Self::Truncated { usage, .. }
            | Self::Malformed { usage, .. } => *usage,
            _ => None,
        }
    }

    /// A fixed phrase that says what failed. It holds no provider text, URL, host or secret, so it is safe to log and to
    /// print. The transport phrases are listed in the model README under "Transport failures".
    pub fn phrase(&self) -> &'static str {
        match self {
            Self::InvalidRequest { status: None, .. } => "the request cannot be encoded",
            Self::InvalidRequest { .. } => "the provider rejected the request",
            Self::CredentialUnreadable { .. } => "the credential could not be read",
            Self::Auth { .. } => "the provider refused the credential",
            Self::SpendLimit { .. } => {
                "the provider account is out of credit or at a spending limit"
            }
            Self::RateLimited { .. } => "the provider's rate limit was reached",
            Self::Overloaded { .. } => "the provider was overloaded",
            Self::Api { .. } => "the provider returned an error status",
            Self::Refused { .. } => "the model refused to answer",
            Self::Truncated { .. } => "the answer reached the output limit",
            Self::Malformed { reason, .. } => reason,
            Self::Timeout => "the provider call timed out",
            Self::Transport { message, .. } => message,
        }
    }

    /// The failure class recorded in the transfer log.
    pub(crate) fn class(&self) -> crate::transfer::FailureClass {
        use crate::transfer::FailureClass as C;
        match self {
            Self::InvalidRequest { .. } => C::InvalidRequest,
            Self::CredentialUnreadable { .. } => C::CredentialUnreadable,
            Self::Auth { .. } => C::Auth,
            Self::SpendLimit { .. } => C::Api,
            Self::RateLimited { .. } => C::RateLimited,
            Self::Overloaded { .. } => C::Overloaded,
            Self::Api { .. } => C::Api,
            Self::Refused { .. } => C::Refused,
            Self::Truncated { .. } => C::Truncated,
            Self::Malformed { .. } => C::Malformed,
            Self::Timeout => C::Timeout,
            Self::Transport { .. } => C::Transport,
        }
    }

    /// What the attempt is charged. Only the explicit zero-charge cases cost nothing: a request the provider rejected
    /// before any work (400, 401, 403, 404, 413, 422), a rate limit (429), an overload (503, 529), a credential that could
    /// not be read, which sent nothing, and a failure known to come before any request byte was written (for example a
    /// connection that was refused, or a name that does not resolve). Every other failure is charged the worst case,
    /// unless it reported usage.
    pub(crate) fn billing(&self) -> Billing {
        match self {
            Self::InvalidRequest { .. }
            | Self::CredentialUnreadable { .. }
            | Self::Auth { .. }
            | Self::RateLimited { .. }
            | Self::Overloaded { .. }
            | Self::Transport {
                before_send: true, ..
            } => Billing::Nothing,
            Self::Refused { usage, .. }
            | Self::Truncated { usage, .. }
            | Self::Malformed { usage, .. } => usage.map_or(Billing::WorstCase, Billing::Reported),
            Self::Api { .. }
            | Self::SpendLimit { .. }
            | Self::Timeout
            | Self::Transport {
                before_send: false, ..
            } => Billing::WorstCase,
        }
    }

    /// Whether, and when, the gateway may try again.
    pub(crate) fn retry(&self) -> Retry {
        match self {
            Self::RateLimited {
                retry_after: Some(after),
                ..
            } => Retry::After(*after),
            Self::RateLimited { .. }
            | Self::Overloaded { .. }
            | Self::Transport {
                before_send: true, ..
            } => Retry::Backoff,
            _ => Retry::Never,
        }
    }
}

/// How a failed attempt is charged against the budget.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Billing {
    /// Nothing was billed.
    Nothing,
    /// Billing is unknown, so the worst case is charged.
    WorstCase,
    /// The reply reported this usage, which is charged.
    Reported(Usage),
}

/// Whether a failed attempt may be retried.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Retry {
    /// Never retried.
    Never,
    /// Retried after the policy's backoff.
    Backoff,
    /// Retried after the provider's own wait.
    After(Duration),
}

impl fmt::Display for ProviderError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidRequest { status, message } => match status {
                Some(status) => write!(
                    f,
                    "the provider rejected the request (HTTP {status}): {message}"
                ),
                None => write!(f, "the request cannot be sent: {message}"),
            },
            Self::CredentialUnreadable { message } => write!(
                f,
                "the credential could not be read, so nothing was sent for this attempt: {message}"
            ),
            Self::Auth { status, message } => {
                write!(
                    f,
                    "the provider refused the credential (HTTP {status}): {message}"
                )
            }
            Self::SpendLimit { message } => write!(
                f,
                "the provider account is out of credit or at a spending limit: {message}"
            ),
            Self::RateLimited { message, .. } => {
                write!(f, "the provider's rate limit was reached: {message}")
            }
            Self::Overloaded { message } => write!(f, "the provider is overloaded: {message}"),
            Self::Api { status, message } => {
                write!(f, "the provider returned HTTP {status}: {message}")
            }
            Self::Refused { .. } => f.write_str("the model refused to answer"),
            Self::Truncated { .. } => f.write_str("the answer reached the output limit"),
            Self::Malformed { reason, .. } => {
                write!(f, "the provider's reply cannot be used: {reason}")
            }
            Self::Timeout => f.write_str("the provider call timed out"),
            Self::Transport { message, .. } => {
                write!(f, "the provider could not be reached: {message}")
            }
        }
    }
}

impl std::error::Error for ProviderError {}

#[cfg(test)]
mod tests {
    use super::*;

    const KEY: &str = "sk-ant-api03-FAKE-TEST-KEY-0123456789";

    #[test]
    fn a_request_id_is_kept_only_when_it_is_plausible_and_free_of_the_key() {
        assert_eq!(
            RequestId::new("req_abc-1.2:3", KEY).as_str(),
            "req_abc-1.2:3"
        );
        assert_eq!(RequestId::new("has space", KEY).as_str(), INVALID);
        assert_eq!(RequestId::new("", KEY).as_str(), INVALID);
        assert_eq!(RequestId::new(&"a".repeat(129), KEY).as_str(), INVALID);
        assert_eq!(RequestId::new(&format!("req_{KEY}"), KEY).as_str(), INVALID);
        // The key prefix is refused even when the key is not known to the caller.
        assert_eq!(RequestId::new("req_sk-ant-x", "").as_str(), INVALID);
    }

    #[test]
    fn reply_facts_take_the_digest_and_length_of_the_body_as_read() {
        let facts = ReplyFacts::new(Some("req_1"), b"abc", KEY);
        assert_eq!(
            facts.provider_request_id().map(RequestId::as_str),
            Some("req_1")
        );
        assert_eq!(facts.response_digest(), Digest::of_bytes(b"abc"));
        assert_eq!(facts.response_bytes(), 3);
        let bare = ReplyFacts::new(None, b"", KEY);
        assert_eq!(bare.provider_request_id(), None);
        assert_eq!(bare.response_bytes(), 0);
    }
}
