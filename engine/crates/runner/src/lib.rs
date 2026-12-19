//! The Docker runner of the v2 engine. It runs one command inside a container against a target snapshot, with no
//! network, no capabilities, a read-only root and no host mounts, and reports what the command did. It is the only way
//! the engine executes anything from a target.
//!
//! The crate drives the Docker CLI of the runner VM, the Colima profile `hypertrial-runner` that v1 uses. It never
//! pulls an image, never starts the VM and never writes a record. See the crate's `README.md` for the guarantees, the
//! threat model, the verification commands and the limits.

#![warn(missing_docs)]

mod args;
mod cancel;
mod colima;
mod docker;
mod error;
mod gate;
mod image;
mod process;
mod request;
mod result;
mod runner;
mod staging;

#[cfg(feature = "fake")]
mod fake;

pub use cancel::CancelHandle;
pub use colima::{
    CONTEXT as RUNNER_CONTEXT, PROFILE as RUNNER_PROFILE, START_COMMAND as RUNNER_START_COMMAND,
};
pub use docker::DockerRunner;
pub use error::{RequestError, RunError, Unavailable};
#[cfg(feature = "fake")]
pub use fake::FakeRunner;
pub use gate::MAX_CONCURRENT_RUNS;
pub use image::ImageRef;
pub use request::{ENV_ALLOWLIST, INPUTS_PATH, Limits, RunRequest, SCRATCH_PATH, SNAPSHOT_PATH};
pub use result::{Outcome, RunResult, log_digest};
pub use runner::Runner;
