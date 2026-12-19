//! The target lock: an advisory exclusive lock on the `.lock` file, held for the life of a `Store`.

use crate::Error;
use std::fs::{File, OpenOptions, TryLockError};
use std::path::Path;

/// Opens the lock file and takes the lock without waiting. A lock held elsewhere is [`Error::Locked`].
///
/// The lock is an open file's lock, so it is released when the returned file is dropped, even after a crash.
pub(super) fn acquire(path: &Path) -> Result<File, Error> {
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(path)
        .map_err(|source| Error::Io {
            path: path.to_owned(),
            source,
        })?;
    match file.try_lock() {
        Ok(()) => Ok(file),
        Err(TryLockError::WouldBlock) => Err(Error::Locked {
            path: path.to_owned(),
        }),
        Err(TryLockError::Error(source)) => Err(Error::Io {
            path: path.to_owned(),
            source,
        }),
    }
}
