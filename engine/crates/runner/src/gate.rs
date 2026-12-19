//! The cap on concurrent container runs.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Condvar, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

/// The most container runs one process may have in flight at once. The gate is per process: two engine processes
/// sharing one runner VM are not coordinated. Raise it only after measuring the VM under load.
pub const MAX_CONCURRENT_RUNS: usize = 1;

const _: () = assert!(MAX_CONCURRENT_RUNS >= 1, "at least one run must be allowed");

static ACTIVE: Mutex<usize> = Mutex::new(0);
static RELEASED: Condvar = Condvar::new();

/// A run's place in the gate. Dropping it frees the place.
#[derive(Debug)]
pub(crate) struct Permit;

/// How often a waiting run checks whether it was cancelled.
const CANCEL_POLL: Duration = Duration::from_millis(50);

/// Waits until fewer than [`MAX_CONCURRENT_RUNS`] runs are in flight, then takes a place. Returns `None` when `cancel`
/// is set first, so a queued run stops waiting as soon as it is cancelled.
pub(crate) fn acquire(cancel: &AtomicBool) -> Option<Permit> {
    let mut active = lock();
    loop {
        if cancel.load(Ordering::SeqCst) {
            return None;
        }
        if *active < MAX_CONCURRENT_RUNS {
            break;
        }
        active = RELEASED
            .wait_timeout(active, CANCEL_POLL)
            .unwrap_or_else(PoisonError::into_inner)
            .0;
    }
    *active += 1;
    Some(Permit)
}

impl Drop for Permit {
    fn drop(&mut self) {
        let mut active = lock();
        *active = active.saturating_sub(1);
        RELEASED.notify_one();
    }
}

fn lock() -> MutexGuard<'static, usize> {
    ACTIVE.lock().unwrap_or_else(PoisonError::into_inner)
}
