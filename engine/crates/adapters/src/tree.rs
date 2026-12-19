//! The digest of a snapshot directory's content: the bytes of every file, its path and whether it is executable. It ties a
//! log to what the container read, not to a revision a caller asserted.

use crate::error::AdapterError;
use hypertrial_contracts::Digest;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

/// The digest of the tree under `root`.
///
/// Every regular file under `root` contributes one record, in order of its path's bytes: the path's length as a big-endian
/// `u64`, the path's UTF-8 bytes with `/` between components, one byte (`1` if any execute bit is set, `0` if not), then
/// the file's content digest as 64 lowercase hexadecimal digits. The digest is the SHA-256 of those records.
///
/// Directories contribute only through the files they hold, so an empty directory does not change it. Symbolic links,
/// special files and names that are not UTF-8 are refused, since they cannot be read the same way on every host. The
/// whole of each file is read into memory.
pub fn snapshot_digest(root: &Path) -> Result<Digest, AdapterError> {
    let mut files = Vec::new();
    collect(root, "", &mut files)?;
    files.sort_by(|left, right| left.0.as_bytes().cmp(right.0.as_bytes()));
    let mut framed = Vec::new();
    for (path, executable, content) in &files {
        let length = u64::try_from(path.len()).unwrap_or(u64::MAX);
        framed.extend_from_slice(&length.to_be_bytes());
        framed.extend_from_slice(path.as_bytes());
        framed.push(u8::from(*executable));
        framed.extend_from_slice(Digest::of_bytes(content).to_string().as_bytes());
    }
    Ok(Digest::of_bytes(&framed))
}

fn collect(
    directory: &Path,
    prefix: &str,
    files: &mut Vec<(String, bool, Vec<u8>)>,
) -> Result<(), AdapterError> {
    let refuse = |detail: String| AdapterError::Snapshot { detail };
    let entries = fs::read_dir(directory)
        .map_err(|error| refuse(format!("{}: {error}", directory.display())))?;
    for entry in entries {
        let entry = entry.map_err(|error| refuse(format!("{}: {error}", directory.display())))?;
        let name = entry
            .file_name()
            .into_string()
            .map_err(|_| refuse(format!("{}: a name is not UTF-8", directory.display())))?;
        let path = entry.path();
        let relative = if prefix.is_empty() {
            name
        } else {
            format!("{prefix}/{name}")
        };
        let kind = entry
            .file_type()
            .map_err(|error| refuse(format!("{}: {error}", path.display())))?;
        if kind.is_symlink() {
            return Err(refuse(format!("{relative} is a symbolic link")));
        } else if kind.is_dir() {
            collect(&path, &relative, files)?;
        } else if kind.is_file() {
            let metadata =
                fs::metadata(&path).map_err(|error| refuse(format!("{relative}: {error}")))?;
            let executable = metadata.permissions().mode() & 0o111 != 0;
            let content =
                fs::read(&path).map_err(|error| refuse(format!("{relative}: {error}")))?;
            files.push((relative, executable, content));
        } else {
            return Err(refuse(format!(
                "{relative} is neither a file nor a directory"
            )));
        }
    }
    Ok(())
}
