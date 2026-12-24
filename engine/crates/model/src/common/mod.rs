//! What the providers share: the endpoint and its name lookup, the transport and body errors, the event-stream framing,
//! and the scrubbing of text a provider sent back. Each rule here applies to every provider.

pub(crate) mod endpoint;
pub(crate) mod framing;
pub(crate) mod scrub;
pub(crate) mod transport;
