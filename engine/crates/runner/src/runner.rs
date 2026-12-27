//! The interface other crates depend on. The Docker implementation and the in-process fake both implement it.

use crate::error::{RunError, Unavailable};
use crate::image::ImageRef;
use crate::request::RunRequest;
use crate::result::RunResult;

/// Runs one command in an isolated container against a target snapshot.
pub trait Runner {
    /// Optional identity of the local implementation and runner configuration.
    /// Absence precludes cross-run evidence reuse. This is no VM attestation.
    fn configuration_digest(&self) -> Option<hypertrial_contracts::Digest> {
        None
    }

    /// Whether this runner can run containers now. An error names the reason.
    fn availability(&self) -> Result<(), Unavailable>;

    /// Whether `image` is present locally. It never pulls.
    fn image_present(&self, image: &ImageRef) -> Result<bool, RunError>;

    /// Runs the request and returns what happened. Refusals, an unavailable runner and a missing image are errors;
    /// anything that happened inside a started container is a [`RunResult`].
    fn run(&self, request: &RunRequest) -> Result<RunResult, RunError>;
}
