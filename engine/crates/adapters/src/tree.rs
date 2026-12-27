//! The digest of a snapshot directory's content: the bytes of every file, its path and whether it is executable. It ties a
//! log to what the container read, not to a revision a caller asserted.

use crate::error::AdapterError;
use hypertrial_contracts::Digest;
use std::fs;
use std::io::Read;

// Align file and byte limits with the repository and staging layers. Count
// empty directories too. Retain digests and paths, never a tree of file bytes.
const MAX_FILE: u64 = 16 * 1024 * 1024;
const MAX_TOTAL: u64 = 256 * 1024 * 1024;
const MAX_ENTRIES: usize = 50_000;
const MAX_DEPTH: usize = 128;
const MAX_NAMES: usize = 16 * 1024 * 1024;

#[derive(Default)]
struct Inventory {
    files: Vec<(String, bool, Digest)>,
    total: u64,
    entries: usize,
    names: usize,
}
impl Inventory {
    fn charge(&mut self, path: &str, depth: usize, size: u64) -> Result<(), AdapterError> {
        self.entries += 1;
        self.names = self.names.saturating_add(path.len());
        self.total = self.total.saturating_add(size);
        if self.entries > MAX_ENTRIES
            || self.names > MAX_NAMES
            || depth > MAX_DEPTH
            || size > MAX_FILE
            || self.total > MAX_TOTAL
        {
            return Err(AdapterError::Snapshot {
                detail: "snapshot exceeds path, depth, entry or byte limit".into(),
            });
        }
        Ok(())
    }
}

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
/// adapter reads at most one bounded file at a time. Limits are 16 MiB per file, 256 MiB in total,
/// 50,000 entries, 128 path components and 16 MiB of relative path names.
pub fn snapshot_digest(root: &Path) -> Result<Digest, AdapterError> {
    let root_kind = fs::symlink_metadata(root).map_err(|e| AdapterError::Snapshot {
        detail: e.to_string(),
    })?;
    if !root_kind.is_dir() {
        return Err(AdapterError::Snapshot {
            detail: "snapshot root must be a directory, not a link".into(),
        });
    }
    let mut inventory = Inventory::default();
    collect(root, "", 1, &mut inventory)?;
    let mut files = inventory.files;
    files.sort_by(|left, right| left.0.as_bytes().cmp(right.0.as_bytes()));
    let mut framed = Vec::new();
    for (path, executable, content) in &files {
        let length = u64::try_from(path.len()).unwrap_or(u64::MAX);
        framed.extend_from_slice(&length.to_be_bytes());
        framed.extend_from_slice(path.as_bytes());
        framed.push(u8::from(*executable));
        framed.extend_from_slice(content.to_string().as_bytes());
    }
    Ok(Digest::of_bytes(&framed))
}

fn collect(
    directory: &Path,
    prefix: &str,
    depth: usize,
    inventory: &mut Inventory,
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
            inventory.charge(&relative, depth, 0)?;
            collect(&path, &relative, depth + 1, inventory)?;
        } else if kind.is_file() {
            let metadata =
                fs::metadata(&path).map_err(|error| refuse(format!("{relative}: {error}")))?;
            let executable = metadata.permissions().mode() & 0o111 != 0;
            let size = metadata.len();
            inventory.charge(&relative, depth, size)?;
            let mut content = Vec::new();
            fs::File::open(&path)
                .and_then(|file| file.take(size + 1).read_to_end(&mut content))
                .map_err(|error| refuse(format!("{relative}: {error}")))?;
            if content.len() as u64 != size {
                return Err(refuse(format!("{relative} changed during hashing")));
            }
            inventory
                .files
                .push((relative, executable, Digest::of_bytes(&content)));
        } else {
            return Err(refuse(format!(
                "{relative} is neither a file nor a directory"
            )));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn snapshot_limits_apply_before_reading_more_data() {
        let mut bounds = Inventory {
            entries: MAX_ENTRIES - 1,
            names: MAX_NAMES - 1,
            total: MAX_TOTAL - 1,
            ..Inventory::default()
        };
        assert!(bounds.charge("x", MAX_DEPTH, 1).is_ok());
        assert!(bounds.charge("", 1, 0).is_err());
        let mut names = Inventory {
            names: MAX_NAMES,
            ..Inventory::default()
        };
        assert!(names.charge("x", 1, 0).is_err());
        let mut bytes = Inventory {
            total: MAX_TOTAL,
            ..Inventory::default()
        };
        assert!(bytes.charge("x", 1, 1).is_err());
        assert!(Inventory::default().charge("x", MAX_DEPTH + 1, 0).is_err());
    }

    #[test]
    fn refuses_an_oversize_sparse_file_or_linked_root() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("root");
        fs::create_dir(&root).unwrap();
        let linked = dir.path().join("linked");
        std::os::unix::fs::symlink(&root, &linked).unwrap();
        assert!(snapshot_digest(&linked).is_err());
        fs::File::create(root.join("large"))
            .unwrap()
            .set_len(MAX_FILE + 1)
            .unwrap();
        assert!(snapshot_digest(&root).is_err());
    }
}
