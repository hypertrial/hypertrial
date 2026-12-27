//! Model providers for the v2 engine: the provider interface, a Claude provider over the Anthropic Messages API,
//! credentials from the macOS Keychain, a named environment variable or the `ant` sign-in, a price table with integer
//! cost, a shared budget, a transfer log, and the gateway that joins them.
//!
//! Every call to a provider goes through [`Gateway`]. It is the only code that makes an [`Attempt`]. File I/O is
//! limited to the transfer log, the directories that hold it, and the `ant` lookup. The crate reads no wall clock: the
//! caller supplies the transfer sink, the allow rule and the timestamp. It times each attempt with a monotonic clock,
//! which is injectable, for the `elapsed_ms` of the transfer log.
//!
//! See the crate's `README.md` for what the crate guarantees, the secret-handling rules, and what it leaves out.

#![warn(missing_docs)]

mod allow;
mod budget;
mod claude;
mod common;
mod credentials;
mod gateway;
mod openai;
mod pricing;
mod provenance;
mod provider;
mod request;
mod response;
mod schema;
mod strict;
mod transfer;

#[cfg(any(test, feature = "fake"))]
pub mod fake;

pub use allow::{AllowError, AllowRule};
pub use budget::{Budget, BudgetError};
pub use claude::{ANTHROPIC_BASE_URL, ClaudeProvider, encode_claude};
pub use common::ConfigError;
pub use credentials::{
    AntProfile, ApiKey, Credential, CredentialError, KEYCHAIN_ACCOUNT, KEYCHAIN_SERVICE,
    OPENAI_KEYCHAIN_ACCOUNT, OPENAI_KEYCHAIN_SERVICE, OpenAiKey, SecretSource, SecretStore,
    SystemStore, load_api_key, load_api_key_from_any, load_openai_key,
};
#[cfg(feature = "fake")]
pub use gateway::take_synced_directories;
pub use gateway::{
    CallError, Completion, Gateway, MonotonicClock, OpenError, RetryPolicy, Sleeper, ThreadSleeper,
    create_dir_durably, sync_dir,
};
pub use openai::{
    Diagnostics, DiagnosticsHandle, OPENAI_BASE_URL, OpenAiProvider, REASONING_EFFORT,
    encode_openai,
};
pub use pricing::{Price, PriceError, PriceTable};
pub use provenance::{AttributionError, total_cost};
pub use provider::{Attempt, Failure, Provider, ProviderError, ReplyFacts, RequestId};
pub use request::{Included, InvalidRequest, MAX_OUTPUT_TOKENS, Message, Part, Request, Role};
pub use response::{Response, StopReason, Usage};
pub use transfer::{
    Declared, FailureClass, JsonLinesSink, LedgerError, LogEvent, LogReadError, MemorySink,
    Outcome, RefusalReason, SinkError, SyncWrite, TransferEntry, TransferIntent, TransferSink,
    read_log, spend_so_far,
};
