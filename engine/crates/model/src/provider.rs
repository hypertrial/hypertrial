//! The provider interface and the errors a provider returns.

use crate::request::Request;
use crate::response::{Response, Usage};
use hypertrial_contracts::Digest;
use std::fmt;
use std::sync::{Mutex, PoisonError};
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

    /// Makes one attempt at sending `attempt.body()` and parses the reply. It must not retry. Once it has read an HTTP
    /// reply, it must call [`Attempt::note_reply`] with what it read, whatever the outcome, so the transfer log keeps it.
    fn exchange(&self, attempt: Attempt<'_>) -> Result<Response, ProviderError>;
}

/// What an HTTP reply carried, as the transfer log records it: the provider's request id when it sent one, and the
/// digest and length of the body bytes received.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReplyFacts {
    /// The provider's request id from the response headers, when it sent one. An implausible value is recorded as `invalid`.
    pub provider_request_id: Option<String>,
    /// The SHA-256 of the body bytes received.
    pub response_digest: Digest,
    /// The number of body bytes received.
    pub response_bytes: u64,
}

/// Where an attempt's reply facts are written. The gateway makes one per attempt and reads it after the attempt, so
/// the facts reach the transfer log whatever the outcome. Nothing is written when no HTTP reply arrived.
#[derive(Debug, Default)]
pub(crate) struct ReplyNote(Mutex<Option<ReplyFacts>>);

impl ReplyNote {
    /// Takes the facts written so far. `None` when no HTTP reply was read.
    pub(crate) fn take(&self) -> Option<ReplyFacts> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).take()
    }
}

/// One attempt at sending a request. Only the gateway creates one.
#[derive(Clone, Copy)]
pub struct Attempt<'a> {
    request: &'a Request,
    body: &'a [u8],
    number: u32,
    reply: &'a ReplyNote,
}

impl<'a> Attempt<'a> {
    pub(crate) fn new(
        request: &'a Request,
        body: &'a [u8],
        number: u32,
        reply: &'a ReplyNote,
    ) -> Self {
        Self {
            request,
            body,
            number,
            reply,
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

    /// Records what an HTTP reply carried: its request id, when the provider sent one, and the bytes of its body as
    /// received, which may be fewer than the whole body when the read failed. Call it once, after the body read.
    pub fn note_reply(&self, provider_request_id: Option<String>, body: &[u8]) {
        let facts = ReplyFacts {
            provider_request_id,
            response_digest: Digest::of_bytes(body),
            response_bytes: u64::try_from(body.len()).unwrap_or(u64::MAX),
        };
        *self.reply.0.lock().unwrap_or_else(PoisonError::into_inner) = Some(facts);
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
