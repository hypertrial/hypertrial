//! An in-process [`Runner`] for other crates' tests. It returns scripted results and records the requests it received.

use crate::cancel::CancelHandle;
use crate::error::{RunError, Unavailable};
use crate::image::ImageRef;
use crate::request::RunRequest;
use crate::result::RunResult;
use crate::runner::Runner;
use std::collections::VecDeque;
use std::sync::{Mutex, MutexGuard, PoisonError};

/// A runner with scripted results. It is available unless built otherwise, and it runs only the images it was given.
/// Each call to [`Runner::run`] takes the next scripted result, in order.
#[derive(Debug)]
pub struct FakeRunner {
    availability: Result<(), Unavailable>,
    images: Vec<ImageRef>,
    results: Mutex<VecDeque<Result<RunResult, RunError>>>,
    requests: Mutex<Vec<RunRequest>>,
    cancel: Option<CancelHandle>,
}

impl Default for FakeRunner {
    fn default() -> Self {
        Self::new()
    }
}

impl FakeRunner {
    /// An available runner with no images and no scripted results.
    pub fn new() -> Self {
        Self {
            availability: Ok(()),
            images: Vec::new(),
            results: Mutex::new(VecDeque::new()),
            requests: Mutex::new(Vec::new()),
            cancel: None,
        }
    }

    /// A runner that reports `reason` from [`Runner::availability`] and refuses every run.
    pub fn unavailable(reason: Unavailable) -> Self {
        Self {
            availability: Err(reason),
            ..Self::new()
        }
    }

    /// Marks `image` as present locally.
    #[must_use]
    pub fn with_image(mut self, image: ImageRef) -> Self {
        self.images.push(image);
        self
    }

    /// Ties the fake to a cancel handle, as [`crate::DockerRunner::with_cancel`] does: once the handle is cancelled, every
    /// run is refused with [`RunError::Cancelled`] and no scripted result is used.
    #[must_use]
    pub fn with_cancel(mut self, cancel: CancelHandle) -> Self {
        self.cancel = Some(cancel);
        self
    }

    /// Queues the result of the next run.
    pub fn push_result(&self, result: Result<RunResult, RunError>) {
        locked(&self.results).push_back(result);
    }

    /// The requests received so far, in order.
    pub fn requests(&self) -> Vec<RunRequest> {
        locked(&self.requests).clone()
    }
}

impl Runner for FakeRunner {
    fn availability(&self) -> Result<(), Unavailable> {
        self.availability.clone()
    }

    fn image_present(&self, image: &ImageRef) -> Result<bool, RunError> {
        Ok(self.images.contains(image))
    }

    fn run(&self, request: &RunRequest) -> Result<RunResult, RunError> {
        locked(&self.requests).push(request.clone());
        self.availability
            .clone()
            .map_err(RunError::RunnerUnavailable)?;
        if !self.images.contains(request.image()) {
            return Err(RunError::ImageMissing {
                image: request.image().to_string(),
            });
        }
        if self.cancel.as_ref().is_some_and(CancelHandle::is_cancelled) {
            return Err(RunError::Cancelled);
        }
        locked(&self.results).pop_front().unwrap_or_else(|| {
            Err(RunError::Undetermined {
                detail: "the fake runner has no scripted result left".to_owned(),
            })
        })
    }
}

/// Locks a fake's state. A poisoned lock still holds the data, which is all a test fake needs.
fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::result::{Outcome, log_digest};
    use std::time::Duration;

    const HEX: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

    fn image() -> ImageRef {
        ImageRef::parse(&format!("python@sha256:{HEX}")).expect("valid image")
    }

    fn request() -> RunRequest {
        let snapshot = std::env::temp_dir();
        RunRequest::new(
            &format!("python@sha256:{HEX}"),
            vec!["python3".to_owned()],
            snapshot,
        )
        .expect("valid request")
    }

    fn result(code: i32) -> RunResult {
        RunResult {
            outcome: Outcome::Exited { code },
            image_id: format!("sha256:{}", "0".repeat(64)),
            stdout: Vec::new(),
            stdout_truncated: false,
            stderr: Vec::new(),
            stderr_truncated: false,
            duration: Duration::ZERO,
            log_digest: log_digest(&[], false, &[], false),
        }
    }

    #[test]
    fn returns_scripted_results_in_order_and_records_requests() {
        let runner = FakeRunner::new().with_image(image());
        runner.push_result(Ok(result(0)));
        runner.push_result(Ok(result(2)));
        assert_eq!(
            runner.run(&request()).map(|r| r.outcome),
            Ok(Outcome::Exited { code: 0 })
        );
        assert_eq!(
            runner.run(&request()).map(|r| r.outcome),
            Ok(Outcome::Exited { code: 2 })
        );
        assert!(matches!(
            runner.run(&request()),
            Err(RunError::Undetermined { .. })
        ));
        assert_eq!(runner.requests().len(), 3);
    }

    #[test]
    fn refuses_an_image_it_was_not_given() {
        let runner = FakeRunner::new();
        runner.push_result(Ok(result(0)));
        assert!(matches!(
            runner.run(&request()),
            Err(RunError::ImageMissing { .. })
        ));
        assert!(!runner.image_present(&image()).unwrap_or(true));
    }

    #[test]
    fn reports_an_unavailable_runner_with_its_reason() {
        let reason = Unavailable::DaemonUnreachable {
            detail: "colima is stopped".to_owned(),
        };
        let runner = FakeRunner::unavailable(reason.clone()).with_image(image());
        assert_eq!(runner.availability(), Err(reason.clone()));
        assert_eq!(
            runner.run(&request()).err(),
            Some(RunError::RunnerUnavailable(reason))
        );
    }
}
