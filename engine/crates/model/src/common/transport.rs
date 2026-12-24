//! The transport of a provider's request: the agent that sends it, the name lookup before the send, and the mapping of
//! connection and body failures to [`ProviderError::Transport`] and its fixed phrases. No phrase holds a URL, a host, an
//! address, an error's text or a secret. The model README lists which error each one comes from.

use super::endpoint::{Endpoint, Lookup, Resolve};
use crate::provider::ProviderError;
use std::io::ErrorKind;
use std::time::Duration;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(30);
/// The longest the name lookup before a send may take. It is counted in the attempt's time limit.
pub(crate) const LOOKUP_LIMIT: Duration = Duration::from_secs(30);
pub(crate) const NAME_NOT_RESOLVED: &str = "the name could not be resolved";
pub(crate) const NAME_LOOKUP_TIMED_OUT: &str = "the name lookup timed out";
const REFUSED: &str = "the connection was refused";
const UNREACHABLE: &str = "the host or network was unreachable";
const TIMED_OUT: &str = "the connection timed out";
const TLS_FAILED: &str = "the TLS handshake failed";
const RESET_OR_CLOSED: &str = "the connection was reset or closed";
const NOT_HTTP: &str = "the reply was not valid HTTP";
const CONNECTION_FAILED: &str = "the connection failed";

/// The agent that sends a request, with a limit of `timeout` on the send and the reply. Proxies are not read, and no
/// redirect is followed, so the key goes only to the endpoint it was sent to.
pub(crate) fn agent(timeout: Duration) -> ureq::Agent {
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
    ureq::Agent::new_with_config(config)
}

/// The name lookup before a send, within `limit`. Nothing is sent before it ends, so a name without an address, or a
/// lookup that does not finish in time, ends the attempt with no sign-in read and no request byte written.
pub(crate) fn resolve_before_send(
    endpoint: &Endpoint,
    resolve: &Resolve,
    limit: Duration,
) -> Result<(), ProviderError> {
    let message = match endpoint.lookup(limit, resolve) {
        Lookup::Found => return Ok(()),
        Lookup::NotFound => NAME_NOT_RESOLVED,
        Lookup::TimedOut => NAME_LOOKUP_TIMED_OUT,
    };
    Err(ProviderError::Transport {
        before_send: true,
        message,
    })
}

/// Connection failures, each with its fixed phrase. `before_send` is true only where the failure is known to come before
/// any request byte: a name that does not resolve, a lookup that times out, a refused connection, and `ConnectionFailed`.
/// An unreachable host or network, and `AddrNotAvailable`, are not known to be before the send, because their error kinds
/// do not say whether a request byte was written, so they are charged the worst case. Everything else is too.
pub(crate) fn transport_error(error: ureq::Error) -> ProviderError {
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
pub(crate) fn body_error(error: ureq::Error) -> ProviderError {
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
