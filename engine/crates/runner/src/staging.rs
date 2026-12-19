//! The archive that carries the snapshot and the inputs into the runner's volumes.
//!
//! No host directory is mounted. The directories are archived as USTAR, with every entry owned by root and never
//! writable (directories `0555`, files `0444`, or `0555` when executable on the host). `docker cp` extracts the archive
//! into a helper container that holds the volumes, before the target is created. The target mounts those volumes
//! read-only, so it sees the trees read-only and owned by root. Symbolic links, special files and anything the format
//! cannot carry are refused, not followed.
//!
//! The archive is planned first, with its entry count and total length checked against the caps, and then streamed to
//! the Docker CLI. Nothing is buffered beyond the plan's list of entries.

use crate::error::RequestError;
use std::fs;
use std::io::{self, Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

/// The most bytes of archive (headers, contents, padding and end blocks) delivered for one run.
pub(crate) const MAX_STAGED_BYTES: u64 = 256 * 1024 * 1024;
/// The most entries (directories and files, including the two roots) delivered for one run.
pub(crate) const MAX_STAGED_ENTRIES: u64 = 50_000;

const BLOCK: u64 = 512;
const DIRECTORY_MODE: u32 = 0o555;
const FILE_MODE: u32 = 0o444;
const EXECUTABLE_MODE: u32 = 0o555;

/// One entry of the archive: a directory, or a regular file with the size it had when planned.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Kind {
    Directory,
    File { size: u64, mode: u32 },
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Entry {
    /// The path inside the archive, such as `snapshot/sub/file`.
    name: String,
    /// The host path the content is read from. Empty for a directory.
    source: PathBuf,
    kind: Kind,
}

/// A checked list of entries, ready to be streamed. Its length is known before anything is written.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Plan {
    entries: Vec<Entry>,
    length: u64,
}

impl Plan {
    /// The archive's total length in bytes, including the end blocks.
    #[cfg(test)]
    pub(crate) fn length(&self) -> u64 {
        self.length
    }

    /// Streams the archive to `out`. A file that changed size since the plan was made is an error, so the archive can
    /// never be shorter or longer than its headers say.
    pub(crate) fn write_to(&self, out: &mut dyn Write) -> io::Result<()> {
        for entry in &self.entries {
            match entry.kind {
                Kind::Directory => header(out, &entry.name, DIRECTORY_MODE, 0, b'5')?,
                Kind::File { size, mode } => {
                    header(out, &entry.name, mode, size, b'0')?;
                    let mut file = fs::File::open(&entry.source)?;
                    let copied = io::copy(&mut (&mut file).take(size), out)?;
                    let mut extra = [0_u8; 1];
                    if copied != size || file.read(&mut extra)? != 0 {
                        return Err(io::Error::other(format!(
                            "{} changed while it was being staged",
                            entry.name
                        )));
                    }
                    let padding = (BLOCK - size % BLOCK) % BLOCK;
                    out.write_all(&vec![0_u8; padding as usize])?;
                }
            }
        }
        out.write_all(&[0_u8; 2 * BLOCK as usize])
    }
}

/// Plans the archive of the snapshot as `snapshot/...` and the inputs, when given, as `inputs/...`, under the caps.
pub(crate) fn plan(snapshot: &Path, inputs: Option<&Path>) -> Result<Plan, RequestError> {
    plan_with_caps(snapshot, inputs, MAX_STAGED_BYTES, MAX_STAGED_ENTRIES)
}

fn plan_with_caps(
    snapshot: &Path,
    inputs: Option<&Path>,
    max_bytes: u64,
    max_entries: u64,
) -> Result<Plan, RequestError> {
    let mut planner = Planner {
        entries: Vec::new(),
        length: 2 * BLOCK,
        max_bytes,
        max_entries,
    };
    planner.add_directory("snapshot", snapshot)?;
    if let Some(inputs) = inputs {
        planner.add_directory("inputs", inputs)?;
    }
    Ok(Plan {
        entries: planner.entries,
        length: planner.length,
    })
}

struct Planner {
    entries: Vec<Entry>,
    length: u64,
    max_bytes: u64,
    max_entries: u64,
}

impl Planner {
    /// Reserves room for one entry of `content` bytes, refusing when a cap would be exceeded.
    fn reserve(&mut self, content: u64) -> Result<(), RequestError> {
        if self.entries.len() as u64 >= self.max_entries {
            return Err(RequestError::StagingLimit {
                what: "entries",
                limit: self.max_entries,
            });
        }
        let padded = content.div_ceil(BLOCK) * BLOCK;
        let length = self.length.saturating_add(BLOCK).saturating_add(padded);
        if length > self.max_bytes {
            return Err(RequestError::StagingLimit {
                what: "bytes",
                limit: self.max_bytes,
            });
        }
        self.length = length;
        Ok(())
    }

    fn add_directory(&mut self, name: &str, directory: &Path) -> Result<(), RequestError> {
        self.reserve(0)?;
        self.entries.push(Entry {
            name: format!("{name}/"),
            source: PathBuf::new(),
            kind: Kind::Directory,
        });
        let mut names = Vec::new();
        for entry in
            fs::read_dir(directory).map_err(|error| unstageable(name, &error.to_string()))?
        {
            let entry = entry.map_err(|error| unstageable(name, &error.to_string()))?;
            let entry_name = entry
                .file_name()
                .into_string()
                .map_err(|_| unstageable(name, "a name is not UTF-8"))?;
            // Counting while reading keeps a directory with millions of names from being collected in full.
            if names.len() as u64 >= self.max_entries {
                return Err(RequestError::StagingLimit {
                    what: "entries",
                    limit: self.max_entries,
                });
            }
            names.push(entry_name);
        }
        names.sort();
        for entry_name in names {
            let path = directory.join(&entry_name);
            let relative = format!("{name}/{entry_name}");
            let metadata = fs::symlink_metadata(&path)
                .map_err(|error| unstageable(&relative, &error.to_string()))?;
            let file_type = metadata.file_type();
            if file_type.is_symlink() {
                return Err(unstageable(&relative, "symbolic links are not delivered"));
            } else if file_type.is_dir() {
                self.add_directory(&relative, &path)?;
            } else if file_type.is_file() {
                let mode = if metadata.permissions().mode() & 0o111 != 0 {
                    EXECUTABLE_MODE
                } else {
                    FILE_MODE
                };
                self.reserve(metadata.len())?;
                self.entries.push(Entry {
                    name: relative,
                    source: path,
                    kind: Kind::File {
                        size: metadata.len(),
                        mode,
                    },
                });
            } else {
                return Err(unstageable(
                    &relative,
                    "only regular files and directories are delivered",
                ));
            }
        }
        Ok(())
    }
}

fn unstageable(path: &str, reason: &str) -> RequestError {
    RequestError::UnstageableEntry {
        path: path.to_owned(),
        reason: reason.to_owned(),
    }
}

/// Writes one USTAR header block. Owner and group are root, and the modification time is zero.
fn header(out: &mut dyn Write, path: &str, mode: u32, size: u64, kind: u8) -> io::Result<()> {
    let (prefix, name) = split_name(path)
        .ok_or_else(|| io::Error::other(format!("{path} is too long for the archive format")))?;
    let mut block = [0_u8; BLOCK as usize];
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
    out.write_all(&block)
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

    fn fixture(label: &str) -> PathBuf {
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

    /// Streams a plan into memory, as the Docker CLI receives it.
    fn bytes(plan: &Plan) -> Vec<u8> {
        let mut out = Vec::new();
        plan.write_to(&mut out).expect("archive streams");
        assert_eq!(
            out.len() as u64,
            plan.length(),
            "the planned length is the streamed length"
        );
        out
    }

    /// Reads the (name, mode, uid, typeflag) of each entry, as a plain tar reader would.
    fn entries(archive: &[u8]) -> Vec<(String, String, String, u8)> {
        let mut out = Vec::new();
        let mut offset = 0;
        while offset + BLOCK as usize <= archive.len() && archive[offset] != 0 {
            let block = &archive[offset..offset + BLOCK as usize];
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
            let content_blocks = usize::try_from(size.div_ceil(BLOCK)).expect("size");
            offset += BLOCK as usize + content_blocks * BLOCK as usize;
        }
        out
    }

    #[test]
    fn the_archive_delivers_root_owned_read_only_entries() {
        let dir = fixture("modes");
        let tar = bytes(&plan(&dir, None).expect("plan builds"));
        assert_eq!(tar.len() % BLOCK as usize, 0);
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
        let tar = bytes(&plan(&snapshot, Some(&inputs)).expect("plan builds"));
        let names: Vec<String> = entries(&tar).into_iter().map(|entry| entry.0).collect();
        assert!(names.contains(&"inputs/".to_owned()));
        assert!(names.contains(&"inputs/a.txt".to_owned()));
    }

    #[test]
    fn a_symbolic_link_is_refused_not_followed() {
        let dir = fixture("link");
        std::os::unix::fs::symlink("/etc/passwd", dir.join("link")).expect("create link");
        let error = plan(&dir, None).expect_err("symlink refused");
        assert!(
            matches!(error, RequestError::UnstageableEntry { ref path, .. } if path == "snapshot/link")
        );
    }

    #[test]
    fn the_entry_count_cap_is_enforced_before_anything_is_streamed() {
        let dir = fixture("entries");
        // The root directory plus three entries: a, sub, sub/run.sh; the cap of three refuses the fourth.
        let error = plan_with_caps(&dir, None, u64::MAX, 3).expect_err("too many entries");
        assert_eq!(
            error,
            RequestError::StagingLimit {
                what: "entries",
                limit: 3
            }
        );
        assert!(plan_with_caps(&dir, None, u64::MAX, 5).is_ok());
    }

    #[test]
    fn the_byte_cap_counts_headers_contents_and_end_blocks() {
        let dir = fixture("bytes");
        let whole = plan_with_caps(&dir, None, u64::MAX, u64::MAX).expect("plan builds");
        // The archive is measured whole, so a cap one byte short of it refuses it and the exact length admits it.
        let error = plan_with_caps(&dir, None, whole.length() - 1, u64::MAX)
            .expect_err("over the byte cap");
        assert!(matches!(
            error,
            RequestError::StagingLimit { what: "bytes", .. }
        ));
        assert!(plan_with_caps(&dir, None, whole.length(), u64::MAX).is_ok());
    }

    #[test]
    fn a_file_that_changes_after_planning_is_an_error_not_a_bad_archive() {
        let dir = fixture("changed");
        let planned = plan(&dir, None).expect("plan builds");
        fs::write(dir.join("a.txt"), b"alpha, now longer").expect("grow the file");
        let mut out = Vec::new();
        let error = planned.write_to(&mut out).expect_err("the size changed");
        assert!(
            error
                .to_string()
                .contains("changed while it was being staged"),
            "{error}"
        );
    }

    #[test]
    fn the_planned_length_matches_the_streamed_bytes() {
        let dir = fixture("length");
        let planned = plan(&dir, None).expect("plan builds");
        assert_eq!(bytes(&planned).len() as u64, planned.length());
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
