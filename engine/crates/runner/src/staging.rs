//! The archive that carries the snapshot and the inputs into the runner's volumes.
//!
//! No host directory is mounted. The directories are archived as USTAR, with every entry owned by root and never
//! writable (directories `0555`, files `0444`, or `0555` when executable on the host). `docker cp` extracts the archive
//! into a helper container that holds the volumes, before the target is created. The target mounts those volumes
//! read-only, so it sees the trees read-only and owned by root. Symbolic links, special files and anything the format
//! cannot carry are refused, not followed.

use crate::error::RequestError;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

/// The most bytes of archive delivered to one container. A larger snapshot is refused rather than buffered.
pub(crate) const MAX_STAGED_BYTES: u64 = 256 * 1024 * 1024;

const BLOCK: usize = 512;
const DIRECTORY_MODE: u32 = 0o555;
const FILE_MODE: u32 = 0o444;
const EXECUTABLE_MODE: u32 = 0o555;

/// Archives the snapshot as `snapshot/...` and the inputs, when given, as `inputs/...`. The archive is copied to `/` of
/// the helper container, so each tree lands in its volume.
pub(crate) fn archive(snapshot: &Path, inputs: Option<&Path>) -> Result<Vec<u8>, RequestError> {
    let mut archive = Vec::new();
    let mut total = 0_u64;
    add_directory(&mut archive, "snapshot", snapshot, &mut total)?;
    if let Some(inputs) = inputs {
        add_directory(&mut archive, "inputs", inputs, &mut total)?;
    }
    archive.resize(archive.len() + 2 * BLOCK, 0);
    Ok(archive)
}

fn add_directory(
    archive: &mut Vec<u8>,
    name: &str,
    directory: &Path,
    total: &mut u64,
) -> Result<(), RequestError> {
    header(archive, &format!("{name}/"), DIRECTORY_MODE, 0, b'5')?;
    let mut entries = Vec::new();
    for entry in fs::read_dir(directory).map_err(|error| unstageable(name, &error.to_string()))? {
        let entry = entry.map_err(|error| unstageable(name, &error.to_string()))?;
        let entry_name = entry
            .file_name()
            .into_string()
            .map_err(|_| unstageable(name, "a name is not UTF-8"))?;
        entries.push(entry_name);
    }
    entries.sort();
    for entry_name in entries {
        let path = directory.join(&entry_name);
        let relative = format!("{name}/{entry_name}");
        let metadata = fs::symlink_metadata(&path)
            .map_err(|error| unstageable(&relative, &error.to_string()))?;
        let file_type = metadata.file_type();
        if file_type.is_symlink() {
            return Err(unstageable(&relative, "symbolic links are not delivered"));
        } else if file_type.is_dir() {
            add_directory(archive, &relative, &path, total)?;
        } else if file_type.is_file() {
            *total = total.saturating_add(metadata.len());
            if *total > MAX_STAGED_BYTES {
                return Err(unstageable(
                    &relative,
                    "the archive would exceed the staging cap",
                ));
            }
            let mode = if metadata.permissions().mode() & 0o111 != 0 {
                EXECUTABLE_MODE
            } else {
                FILE_MODE
            };
            let content =
                fs::read(&path).map_err(|error| unstageable(&relative, &error.to_string()))?;
            let size =
                u64::try_from(content.len()).map_err(|_| unstageable(&relative, "too large"))?;
            header(archive, &relative, mode, size, b'0')?;
            archive.extend_from_slice(&content);
            let padding = (BLOCK - content.len() % BLOCK) % BLOCK;
            archive.resize(archive.len() + padding, 0);
        } else {
            return Err(unstageable(
                &relative,
                "only regular files and directories are delivered",
            ));
        }
    }
    Ok(())
}

fn unstageable(path: &str, reason: &str) -> RequestError {
    RequestError::UnstageableEntry {
        path: path.to_owned(),
        reason: reason.to_owned(),
    }
}

/// Writes one USTAR header block. Owner and group are root, and the modification time is zero.
fn header(
    archive: &mut Vec<u8>,
    path: &str,
    mode: u32,
    size: u64,
    kind: u8,
) -> Result<(), RequestError> {
    let (prefix, name) = split_name(path).ok_or_else(|| RequestError::UnstageableEntry {
        path: path.to_owned(),
        reason: "the path is too long for the archive format".to_owned(),
    })?;
    let mut block = [0_u8; BLOCK];
    put(&mut block[0..100], name.as_bytes());
    put_octal(&mut block[100..108], u64::from(mode));
    put_octal(&mut block[108..116], 0);
    put_octal(&mut block[116..124], 0);
    put_octal(&mut block[124..136], size);
    put_octal(&mut block[136..148], 0);
    block[148..156].copy_from_slice(b"        ");
    block[156] = kind;
    block[257..263].copy_from_slice(b"ustar\0");
    block[263..265].copy_from_slice(b"00");
    put_octal(&mut block[329..337], 0);
    put_octal(&mut block[337..345], 0);
    put(&mut block[345..500], prefix.as_bytes());
    let sum: u32 = block.iter().map(|byte| u32::from(*byte)).sum();
    put_octal(&mut block[148..155], u64::from(sum));
    block[155] = b' ';
    archive.extend_from_slice(&block);
    Ok(())
}

/// Splits a path into the USTAR prefix (at most 155 bytes) and name (at most 100 bytes), at a `/`.
fn split_name(path: &str) -> Option<(&str, &str)> {
    if path.len() <= 100 {
        return Some(("", path));
    }
    path.match_indices('/')
        .map(|(index, _)| (&path[..index], &path[index + 1..]))
        .find(|(prefix, name)| prefix.len() <= 155 && !name.is_empty() && name.len() <= 100)
}

fn put(field: &mut [u8], value: &[u8]) {
    let length = value.len().min(field.len());
    field[..length].copy_from_slice(&value[..length]);
}

/// Writes a number as zero-padded octal, filling the field with a trailing NUL.
fn put_octal(field: &mut [u8], value: u64) {
    let digits = format!("{value:0width$o}", width = field.len() - 1);
    put(field, digits.as_bytes());
    if let Some(last) = field.last_mut() {
        *last = 0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::env;
    use std::sync::atomic::{AtomicU64, Ordering};

    fn fixture(label: &str) -> std::path::PathBuf {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let dir = env::temp_dir().join(format!(
            "hypertrial-runner-staging-{}-{label}-{}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(dir.join("sub")).expect("create fixture");
        fs::write(dir.join("a.txt"), b"alpha").expect("write fixture");
        fs::write(dir.join("sub").join("run.sh"), b"#!/bin/sh\n").expect("write fixture");
        let mut permissions = fs::metadata(dir.join("sub").join("run.sh"))
            .expect("metadata")
            .permissions();
        permissions.set_mode(0o755);
        fs::set_permissions(dir.join("sub").join("run.sh"), permissions).expect("chmod");
        dir
    }

    /// Reads the (name, mode, uid, typeflag) of each entry, as a plain tar reader would.
    fn entries(archive: &[u8]) -> Vec<(String, String, String, u8)> {
        let mut out = Vec::new();
        let mut offset = 0;
        while offset + BLOCK <= archive.len() && archive[offset] != 0 {
            let block = &archive[offset..offset + BLOCK];
            let name = String::from_utf8_lossy(&block[0..100])
                .trim_end_matches('\0')
                .to_owned();
            let mode = String::from_utf8_lossy(&block[100..108])
                .trim_end_matches('\0')
                .to_owned();
            let uid = String::from_utf8_lossy(&block[108..116])
                .trim_end_matches('\0')
                .to_owned();
            let size = u64::from_str_radix(
                String::from_utf8_lossy(&block[124..135]).trim_end_matches('\0'),
                8,
            )
            .expect("octal size");
            out.push((name, mode, uid, block[156]));
            let content_blocks = usize::try_from(size).expect("size").div_ceil(BLOCK);
            offset += BLOCK + content_blocks * BLOCK;
        }
        out
    }

    #[test]
    fn the_archive_delivers_root_owned_read_only_entries() {
        let dir = fixture("modes");
        let tar = archive(&dir, None).expect("archive builds");
        assert_eq!(tar.len() % BLOCK, 0);
        let listed = entries(&tar);
        let names: Vec<&str> = listed.iter().map(|entry| entry.0.as_str()).collect();
        assert_eq!(
            names,
            [
                "snapshot/",
                "snapshot/a.txt",
                "snapshot/sub/",
                "snapshot/sub/run.sh"
            ]
        );
        for (name, mode, uid, _) in &listed {
            assert_eq!(uid, "0000000", "{name} must be owned by root");
            let writable = u32::from_str_radix(mode, 8).expect("mode") & 0o222;
            assert_eq!(writable, 0, "{name} must not be writable by anyone");
        }
        assert_eq!(
            listed[3].1, "0000555",
            "an executable file keeps its execute bit only"
        );
        assert_eq!(listed[1].1, "0000444");
    }

    #[test]
    fn inputs_are_archived_beside_the_snapshot() {
        let snapshot = fixture("snap");
        let inputs = fixture("inputs");
        let tar = archive(&snapshot, Some(&inputs)).expect("archive builds");
        let names: Vec<String> = entries(&tar).into_iter().map(|entry| entry.0).collect();
        assert!(names.contains(&"inputs/".to_owned()));
        assert!(names.contains(&"inputs/a.txt".to_owned()));
    }

    #[test]
    fn a_symbolic_link_is_refused_not_followed() {
        let dir = fixture("link");
        std::os::unix::fs::symlink("/etc/passwd", dir.join("link")).expect("create link");
        let error = archive(&dir, None).expect_err("symlink refused");
        assert!(
            matches!(error, RequestError::UnstageableEntry { ref path, .. } if path == "snapshot/link")
        );
    }

    #[test]
    fn a_long_path_is_split_or_refused() {
        let short = split_name("snapshot/a.txt");
        assert_eq!(short, Some(("", "snapshot/a.txt")));
        let long = format!("snapshot/{}/file.txt", "d".repeat(120));
        let (prefix, name) = split_name(&long).expect("splits at a slash");
        assert!(prefix.len() <= 155 && name.len() <= 100);
        assert_eq!(split_name(&"x".repeat(300)), None);
    }

    #[test]
    fn the_checksum_is_the_header_sum_with_a_blank_checksum_field() {
        let mut archive_bytes = Vec::new();
        header(&mut archive_bytes, "snapshot/", DIRECTORY_MODE, 0, b'5').expect("header");
        let stored = std::str::from_utf8(&archive_bytes[148..154]).expect("octal checksum");
        let stored = u32::from_str_radix(stored, 8).expect("checksum value");
        let mut blank = archive_bytes.clone();
        blank[148..156].copy_from_slice(b"        ");
        let sum: u32 = blank.iter().map(|byte| u32::from(*byte)).sum();
        assert_eq!(stored, sum);
    }
}
