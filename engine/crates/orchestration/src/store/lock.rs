//! The target lock: an advisory lock on the `.lock` file. A writer takes it exclusively for the life of its `Store`. A
//! read-only verify takes it shared, so it can run beside other readers but never beside a writer.

use crate::Error;
use std::fs::{File, OpenOptions, TryLockError};
use std::io;
use std::path::Path;

/// Opens the lock file and takes the exclusive lock without waiting. A lock held elsewhere is [`Error::Locked`].
///
/// The lock belongs to an open file, so it is released when the returned file is dropped, even after a crash.
pub(super) fn acquire(path: &Path) -> Result<File, Error> {
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(path)
        .map_err(|source| io_error(path, source))?;
    match file.try_lock() {
        Ok(()) => Ok(file),
        Err(TryLockError::WouldBlock) => Err(Error::Locked {
            path: path.to_owned(),
        }),
        Err(TryLockError::Error(source)) => Err(io_error(path, source)),
    }
}

/// Takes the shared lock on an existing lock file, without waiting. A missing lock file is `Ok(None)`: the file is
/// not created. A writer's exclusive lock is [`Error::Locked`].
pub(super) fn acquire_shared(path: &Path) -> Result<Option<File>, Error> {
    let file = match OpenOptions::new().read(true).open(path) {
        Ok(file) => file,
        Err(source) if source.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(source) => return Err(io_error(path, source)),
    };
    match file.try_lock_shared() {
        Ok(()) => Ok(Some(file)),
        Err(TryLockError::WouldBlock) => Err(Error::Locked {
            path: path.to_owned(),
        }),
        Err(TryLockError::Error(source)) => Err(io_error(path, source)),
    }
}

fn io_error(path: &Path, source: io::Error) -> Error {
    Error::Io {
        path: path.to_owned(),
        source,
    }
}
