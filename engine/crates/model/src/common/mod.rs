//! What the providers share: the endpoint and its name lookup, the transport and body errors, the event-stream framing,
//! and the scrubbing of text a provider sent back. Each rule here applies to every provider.

use std::fmt;

pub(crate) mod endpoint;
pub(crate) mod framing;
pub(crate) mod scrub;
pub(crate) mod transport;

/// A configuration a provider refuses. Its message names the provider.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ConfigError {
    pub(crate) provider: &'static str,
    pub(crate) reason: &'static str,
}

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "invalid {} provider configuration: {}",
            self.provider, self.reason
        )
    }
}

impl std::error::Error for ConfigError {}
