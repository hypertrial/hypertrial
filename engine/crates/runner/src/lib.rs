//! The Docker runner of the v2 engine. It runs one command inside a container against a target snapshot, with the
//! snapshot read-only and no network, and reports what happened. It is the only way the engine executes anything
//! from a target.
//!
//! The crate shells out to the `docker` CLI. It never pulls an image, never starts Colima and never writes a record.
//! See the crate's `README.md` for the guarantees, the threat model and the limits.

#![warn(missing_docs)]

mod docker;
mod error;
mod fake;
mod image;
mod request;
mod result;
mod runner;

pub use docker::DockerRunner;
pub use error::{RequestError, RunError, Unavailable};
pub use fake::FakeRunner;
pub use image::ImageRef;
pub use request::{ENV_ALLOWLIST, INPUTS_PATH, Limits, RunRequest, SCRATCH_PATH, SNAPSHOT_PATH};
pub use result::{Outcome, RunResult, log_digest};
pub use runner::Runner;
