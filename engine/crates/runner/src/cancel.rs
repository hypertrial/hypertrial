//! A cancel handle: a shared flag that stops the runs of a runner, killing their containers.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

/// A shared, sticky cancel flag. Once cancelled it stays cancelled: a runner that holds it refuses further runs with
/// [`crate::RunError::Cancelled`]. Start a new runner with a new handle to run again.
///
/// Cancelling stops the run in its supervision loop, which kills the container and removes it. Creation and staging
/// are not interrupted, so a cancel during them takes effect at the next check.
#[derive(Debug, Clone, Default)]
pub struct CancelHandle {
    flag: Arc<AtomicBool>,
}

impl CancelHandle {
    /// A handle that is not cancelled.
    pub fn new() -> Self {
        Self::default()
    }

    /// Cancels every run that holds this handle.
    pub fn cancel(&self) {
        self.flag.store(true, Ordering::Relaxed);
    }

    /// Whether [`CancelHandle::cancel`] has been called.
    pub fn is_cancelled(&self) -> bool {
        self.flag.load(Ordering::Relaxed)
    }

    /// The flag itself, for supervision.
    pub(crate) fn flag(&self) -> &AtomicBool {
        &self.flag
    }
}
