//! Git access through the `git` command: opening a work tree, pinning a commit, and exporting its tree to a
//! snapshot. Only read-only subcommands run (`rev-parse --show-toplevel`, `cat-file`, `ls-tree`).

use crate::error::{RepositoryError, io_at, surfaced};
use crate::snapshot::{
    FileEntry, MAX_BLOB_BYTES, MAX_SNAPSHOT_BYTES, Manifest, Origin, Snapshot, prepare_output,
    write_file,
};
use hypertrial_contracts::{Digest, RelPath, Revision};
use std::ffi::OsStr;
use std::fs;
use std::io::{self, BufRead, BufReader, BufWriter, Read, Write};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

/// A non-bare Git work tree opened for reading. The crate never writes to it.
#[derive(Debug)]
pub struct Repository {
    root: PathBuf,
}

/// One blob in a commit's tree, as `ls-tree` lists it.
struct TreeFile {
    path: RelPath,
    executable: bool,
    oid: String,
}

impl Repository {
    /// Opens the work tree whose top level is `path`.
    ///
    /// Refuses a path that is not the top level of a non-bare work tree, so a subdirectory does not silently open
    /// its enclosing repository. Bare repositories are refused too.
    pub fn open(path: &Path) -> Result<Self, RepositoryError> {
        let not_a_repository = || RepositoryError::NotARepository {
            path: path.to_owned(),
        };
        let root = path.canonicalize().map_err(|_| not_a_repository())?;
        check_storage(&root)?;
        let output = git(&root)
            .args(["rev-parse", "--show-toplevel"])
            .output()
            .map_err(io_at(&root))?;
        if !output.status.success() {
            return Err(not_a_repository());
        }
        let top = PathBuf::from(OsStr::from_bytes(output.stdout.trim_ascii_end()))
            .canonicalize()
            .map_err(|_| not_a_repository())?;
        if top != root {
            return Err(not_a_repository());
        }
        Ok(Self { root })
    }

    /// The top level of the work tree.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Pins `requested` to a full commit hash.
    ///
    /// Only 40 (or 64) lowercase hexadecimal digits are accepted. A short hash, a branch or tag name, `HEAD`, and
    /// an expression such as `main~1` are refused, since each could name a different commit later. The commit must
    /// exist and be a commit. The working tree is not read: a snapshot is always a commit's tree.
    pub fn pin(&self, requested: &str) -> Result<Revision, RepositoryError> {
        let revision = Revision::new(requested).map_err(|_| RepositoryError::NotAFullRevision {
            given: requested.to_owned(),
        })?;
        self.check_commit(&revision)?;
        Ok(revision)
    }

    /// Returns the immediate parents of a pinned commit in Git's recorded order.
    pub fn parents(&self, revision: &Revision) -> Result<Vec<Revision>, RepositoryError> {
        self.check_commit(revision)?;
        let output = self.run(
            "rev-list",
            &["rev-list", "--parents", "-n", "1", revision.as_str()],
        )?;
        if !output.status.success() {
            return Err(git_failure("rev-list", &output));
        }
        let line = std::str::from_utf8(&output.stdout).map_err(|_| RepositoryError::Git {
            command: "rev-list",
            detail: "commit parents are not UTF-8".to_owned(),
        })?;
        let mut ids = line.split_whitespace();
        if ids.next() != Some(revision.as_str()) {
            return Err(RepositoryError::Git {
                command: "rev-list",
                detail: "commit identity did not match the requested revision".to_owned(),
            });
        }
        ids.map(|id| {
            Revision::new(id).map_err(|_| RepositoryError::Git {
                command: "rev-list",
                detail: "invalid parent revision".to_owned(),
            })
        })
        .collect()
    }

    /// Exports the tree of `revision` (which must be pinned) into `out` and returns it as a snapshot.
    ///
    /// `out` must be missing or empty, and must not be inside the repository. The export refuses a tree that holds
    /// a symbolic link or a submodule, since a snapshot holds regular files only. Nothing is written if the commit
    /// or the tree is refused. If a later step fails, `out` may hold a partial export and should be discarded.
    pub fn export(&self, revision: &Revision, out: &Path) -> Result<Snapshot, RepositoryError> {
        self.export_avoiding(revision, out, &[])
    }

    /// `export`, also refusing an output that overlaps any of `avoid`.
    pub(crate) fn export_avoiding(
        &self,
        revision: &Revision,
        out: &Path,
        avoid: &[&Path],
    ) -> Result<Snapshot, RepositoryError> {
        check_storage(&self.root)?;
        self.check_commit(revision)?;
        let files = self.tree_files(revision)?;
        self.check_sizes(&files)?;
        let mut all_avoid: Vec<&Path> = avoid.to_vec();
        all_avoid.push(&self.root);
        prepare_output(out, &all_avoid)?;
        let manifest = self.write_blobs(&files, out)?;
        let root = out.canonicalize().map_err(io_at(out))?;
        Ok(Snapshot::from_manifest(
            root,
            Origin::Commit(revision.clone()),
            manifest,
        ))
    }

    /// Checks that `revision` names an object of type commit.
    fn check_commit(&self, revision: &Revision) -> Result<(), RepositoryError> {
        let output = self.run("cat-file", &["cat-file", "-t", revision.as_str()])?;
        if !output.status.success() {
            return Err(RepositoryError::UnknownRevision {
                revision: revision.clone(),
            });
        }
        let found = String::from_utf8_lossy(output.stdout.trim_ascii_end()).into_owned();
        if found != "commit" {
            return Err(RepositoryError::NotACommit {
                revision: revision.clone(),
                found,
            });
        }
        Ok(())
    }

    /// Lists the blobs of `revision`'s tree, refusing entries a snapshot cannot hold.
    fn tree_files(&self, revision: &Revision) -> Result<Vec<TreeFile>, RepositoryError> {
        let output = self.run(
            "ls-tree",
            &["ls-tree", "-r", "-z", "--full-tree", revision.as_str()],
        )?;
        if !output.status.success() {
            return Err(git_failure("ls-tree", &output));
        }
        let malformed = || RepositoryError::Git {
            command: "ls-tree",
            detail: "a record has no tab between its metadata and its path".to_owned(),
        };
        let mut files = Vec::new();
        for record in output.stdout.split(|byte| *byte == 0) {
            if record.is_empty() {
                continue;
            }
            let tab = record
                .iter()
                .position(|byte| *byte == b'\t')
                .ok_or_else(malformed)?;
            let (meta, raw_path) = (&record[..tab], &record[tab + 1..]);
            let path_text = String::from_utf8_lossy(raw_path).into_owned();
            let fields: Vec<&[u8]> = meta.split(|byte| *byte == b' ').collect();
            let [mode, _kind, oid] = fields.as_slice() else {
                return Err(malformed());
            };
            let executable = match *mode {
                b"100644" => false,
                b"100755" => true,
                b"120000" => {
                    return Err(RepositoryError::UnsupportedEntry {
                        path: path_text,
                        kind: "a symbolic link",
                    });
                }
                b"160000" => {
                    return Err(RepositoryError::UnsupportedEntry {
                        path: path_text,
                        kind: "a submodule",
                    });
                }
                _ => {
                    return Err(RepositoryError::UnsupportedEntry {
                        path: path_text,
                        kind: "an entry of an unknown mode",
                    });
                }
            };
            let path = std::str::from_utf8(raw_path)
                .ok()
                .and_then(|text| RelPath::new(text).ok())
                .ok_or_else(|| RepositoryError::InvalidPath {
                    path: surfaced(&path_text),
                })?;
            if path
                .as_str()
                .split('/')
                .any(|part| part.eq_ignore_ascii_case(".git"))
            {
                return Err(RepositoryError::GitMetadata {
                    path: PathBuf::from(surfaced(path.as_str())),
                });
            }
            let oid = String::from_utf8_lossy(oid).into_owned();
            files.push(TreeFile {
                path,
                executable,
                oid,
            });
        }
        files.sort_by(|left, right| left.path.cmp(&right.path));
        Ok(files)
    }

    /// Checks every blob's declared size against `MAX_BLOB_BYTES` and the total against `MAX_SNAPSHOT_BYTES`, before
    /// any blob is read, so an oversize export writes nothing.
    fn check_sizes(&self, files: &[TreeFile]) -> Result<(), RepositoryError> {
        let mut child = git(&self.root)
            .args(["cat-file", "--batch-check"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(io_at(&self.root))?;
        let Some(stdin) = child.stdin.take() else {
            let _ = child.kill();
            return Err(RepositoryError::Git {
                command: "cat-file",
                detail: "the process has no input pipe".to_owned(),
            });
        };
        let oids: Vec<String> = files.iter().map(|file| file.oid.clone()).collect();
        let writer_oids = oids;
        let output = std::thread::scope(|scope| {
            // The writer runs beside `wait_with_output`, which reads both output pipes, so no pipe can stall.
            scope.spawn(move || {
                let mut stdin = BufWriter::new(stdin);
                for oid in &writer_oids {
                    stdin.write_all(oid.as_bytes())?;
                    stdin.write_all(b"\n")?;
                }
                stdin.flush()
            });
            child.wait_with_output()
        })
        .map_err(io_at(&self.root))?;
        if !output.status.success() {
            return Err(git_failure("cat-file", &output));
        }
        let text = String::from_utf8_lossy(&output.stdout);
        let mut total: u64 = 0;
        let lines: Vec<&str> = text.lines().collect();
        if lines.len() != files.len() {
            return Err(RepositoryError::Git {
                command: "cat-file",
                detail: "the size listing does not match the tree".to_owned(),
            });
        }
        for (file, line) in files.iter().zip(lines) {
            let size = line
                .rsplit(' ')
                .next()
                .and_then(|field| field.parse::<u64>().ok())
                .ok_or_else(|| RepositoryError::Git {
                    command: "cat-file",
                    detail: format!("no size for {}", surfaced(file.path.as_str())),
                })?;
            if size > MAX_BLOB_BYTES {
                return Err(RepositoryError::BlobTooLarge {
                    path: file.path.as_str().to_owned(),
                    size,
                    limit: MAX_BLOB_BYTES,
                });
            }
            total = total.saturating_add(size);
        }
        if total > MAX_SNAPSHOT_BYTES {
            return Err(RepositoryError::SnapshotTooLarge {
                size: total,
                limit: MAX_SNAPSHOT_BYTES,
            });
        }
        Ok(())
    }

    /// Writes the blobs of `files` under `out` through one `cat-file --batch` process, and returns their manifest.
    fn write_blobs(&self, files: &[TreeFile], out: &Path) -> Result<Manifest, RepositoryError> {
        let mut child = git(&self.root)
            .args(["cat-file", "--batch"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            // Git's diagnostics are not read, so they are discarded: a full stderr pipe would stall the reader.
            .stderr(Stdio::null())
            .spawn()
            .map_err(io_at(&self.root))?;
        let stdin = child.stdin.take();
        let stdout = child.stdout.take();
        let (Some(stdin), Some(stdout)) = (stdin, stdout) else {
            let _ = child.kill();
            let _ = child.wait();
            return Err(RepositoryError::Git {
                command: "cat-file",
                detail: "the process has no pipes".to_owned(),
            });
        };
        let mut manifest = Manifest::new();
        let read = std::thread::scope(|scope| {
            // The writer runs beside the reader so that neither pipe can fill and stall the other.
            let writer = scope.spawn(move || {
                let mut stdin = BufWriter::new(stdin);
                for file in files {
                    stdin.write_all(file.oid.as_bytes())?;
                    stdin.write_all(b"\n")?;
                }
                stdin.flush()
            });
            let read = read_blobs(BufReader::new(stdout), files, out, &mut manifest);
            if read.is_err() {
                let _ = child.kill();
            }
            let _ = writer.join();
            read
        });
        let status = child.wait().map_err(io_at(&self.root))?;
        read?;
        if !status.success() {
            return Err(RepositoryError::Git {
                command: "cat-file",
                detail: format!("exited with {status}"),
            });
        }
        Ok(manifest)
    }

    /// Runs a read-only Git subcommand in the repository and returns its output.
    fn run(&self, command: &'static str, args: &[&str]) -> Result<Output, RepositoryError> {
        git(&self.root)
            .args(args)
            .output()
            .map_err(|error| RepositoryError::Git {
                command,
                detail: error.to_string(),
            })
    }
}

/// Reads one blob per file, in the order given, checks each header against its object ID, and writes the file.
fn read_blobs(
    mut reader: impl BufRead,
    files: &[TreeFile],
    out: &Path,
    manifest: &mut Manifest,
) -> Result<(), RepositoryError> {
    let protocol = |detail: &str| RepositoryError::Git {
        command: "cat-file",
        detail: detail.to_owned(),
    };
    for file in files {
        let mut header = String::new();
        let read = reader
            .read_line(&mut header)
            .map_err(|error| protocol(&error.to_string()))?;
        if read == 0 {
            return Err(protocol("output ended before every object was read"));
        }
        let fields: Vec<&str> = header.trim_end_matches('\n').split(' ').collect();
        let size = match fields.as_slice() {
            [oid, "blob", size] if *oid == file.oid => size
                .parse::<usize>()
                .map_err(|_| protocol("an object size is not a number"))?,
            _ => {
                return Err(protocol(
                    "an object is missing or is not the blob requested",
                ));
            }
        };
        // The size was checked against MAX_BLOB_BYTES before this point. The bytes are read through a bounded reader
        // into a buffer that grows as they arrive, so the header's claim alone allocates nothing.
        let mut content = Vec::new();
        (&mut reader)
            .take(size as u64)
            .read_to_end(&mut content)
            .map_err(|error| protocol(&error.to_string()))?;
        if content.len() != size {
            return Err(protocol("an object is shorter than its header says"));
        }
        let mut terminator = [0_u8; 1];
        reader
            .read_exact(&mut terminator)
            .map_err(|error| protocol(&error.to_string()))?;
        if terminator != *b"\n" {
            return Err(protocol("an object is not followed by a newline"));
        }
        write_file(out, &file.path, file.executable, &content)?;
        manifest.insert(
            file.path.clone(),
            FileEntry::new(file.executable, Digest::of_bytes(&content)),
        );
    }
    Ok(())
}

/// Refuses storage that could make Git read objects from anywhere but this repository: a `.git` file (a gitfile or a
/// linked worktree), object alternates, a partial clone, or a promisor remote. Git may fetch a missing object from
/// a promisor remote, and the remote and its filter come from the target's own configuration, so none of these is
/// read. Runs before any object read, and again before each export.
fn check_storage(root: &Path) -> Result<(), RepositoryError> {
    let dot_git = root.join(".git");
    match fs::symlink_metadata(&dot_git) {
        Ok(metadata) if metadata.is_dir() => {}
        Ok(_) => {
            return Err(RepositoryError::UnsafeStorage {
                path: root.to_owned(),
                reason: "its .git is a file or a link, which can point at another repository",
            });
        }
        // A missing .git is left to `rev-parse`, which reports it as not a repository.
        Err(_) => return Ok(()),
    }
    // Git reads these from .git. A link at any of them could point at another repository's storage.
    for name in ["objects/info", "info", "packed-refs", "HEAD", "config"] {
        let linked = fs::symlink_metadata(dot_git.join(name))
            .is_ok_and(|metadata| metadata.file_type().is_symlink());
        if linked {
            return Err(RepositoryError::UnsafeStorage {
                path: root.to_owned(),
                reason: "a file or directory Git reads from .git is a symbolic link",
            });
        }
    }
    for tree in ["objects", "refs"] {
        refuse_links_under(root, &dot_git.join(tree))?;
    }
    for alternates in ["objects/info/alternates", "objects/info/http-alternates"] {
        if fs::symlink_metadata(dot_git.join(alternates)).is_ok() {
            return Err(RepositoryError::UnsafeStorage {
                path: root.to_owned(),
                reason: "it borrows objects through alternates",
            });
        }
    }
    let output = git(root)
        .args(["config", "--list", "-z"])
        .output()
        .map_err(io_at(root))?;
    if !output.status.success() {
        return Err(git_failure("config", &output));
    }
    for record in output.stdout.split(|byte| *byte == 0) {
        let key = record
            .split(|byte| *byte == b'\n')
            .next()
            .unwrap_or_default();
        let key = String::from_utf8_lossy(key).to_ascii_lowercase();
        let reason = if key == "extensions.partialclone" {
            Some("it is a partial clone (extensions.partialClone)")
        } else if key.starts_with("remote.")
            && (key.ends_with(".promisor") || key.ends_with(".partialclonefilter"))
        {
            Some("it names a promisor remote or partial-clone filter")
        } else {
            None
        };
        if let Some(reason) = reason {
            return Err(RepositoryError::UnsafeStorage {
                path: root.to_owned(),
                reason,
            });
        }
    }
    Ok(())
}

/// Refuses a symbolic link at any depth under `dir`, a directory of `.git` that Git reads objects or refs from. A
/// missing directory is left to Git, which reports it. Entries are classified without following links. Git may remove
/// an entry while this walks, as when it packs loose objects: an entry that is gone holds no link, so it is skipped.
fn refuse_links_under(root: &Path, dir: &Path) -> Result<(), RepositoryError> {
    match fs::symlink_metadata(dir) {
        Ok(metadata) if metadata.is_dir() => {}
        Ok(metadata) if metadata.file_type().is_symlink() => {
            return Err(storage_link(root));
        }
        _ => return Ok(()),
    }
    let mut pending = vec![dir.to_owned()];
    while let Some(current) = pending.pop() {
        let Some(entries) = unless_gone(fs::read_dir(&current), &current)? else {
            continue;
        };
        for entry in entries {
            let entry = entry.map_err(io_at(&current))?;
            let Some(file_type) = unless_gone(entry.file_type(), &entry.path())? else {
                continue;
            };
            if file_type.is_symlink() {
                return Err(storage_link(root));
            }
            if file_type.is_dir() {
                pending.push(entry.path());
            }
        }
    }
    Ok(())
}

/// What was read at `path`, or `None` when nothing is there any more. Every other failure is an error.
fn unless_gone<T>(read: io::Result<T>, path: &Path) -> Result<Option<T>, RepositoryError> {
    match read {
        Ok(value) => Ok(Some(value)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(io_at(path)(error)),
    }
}

/// The refusal for a symbolic link that Git would read as storage.
fn storage_link(root: &Path) -> RepositoryError {
    RepositoryError::UnsafeStorage {
        path: root.to_owned(),
        reason: "a symbolic link is under .git/objects or .git/refs, which Git reads",
    }
}

/// A `git` command with the environment scrubbed: no caller configuration, no hooks, no pager, no prompts, and no
/// replacement objects. The command runs in `root` with `-C`.
///
/// The environment is cleared and only `PATH` is kept, so the user's and the system's Git configuration are not
/// read (`GIT_CONFIG_NOSYSTEM`, and `GIT_CONFIG_GLOBAL` where git supports it, which also points global config at
/// nothing). Git versions before 2.32 ignore `GIT_CONFIG_GLOBAL`; with `HOME` unset they read no global file
/// either. The minimum version is not tested below the one this crate was run with (see README).
fn git(root: &Path) -> Command {
    let mut command = Command::new("git");
    command.env_clear();
    if let Some(path) = std::env::var_os("PATH") {
        command.env("PATH", path);
    }
    command
        .env("LC_ALL", "C")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_PAGER", "cat")
        .env("GIT_NO_REPLACE_OBJECTS", "1")
        .env("GIT_NO_LAZY_FETCH", "1")
        .env("GIT_OPTIONAL_LOCKS", "0")
        .args([
            "-c",
            "core.hooksPath=/dev/null",
            "--no-pager",
            "--no-replace-objects",
            "-C",
        ])
        .arg(root)
        .stdin(Stdio::null());
    command
}

/// The error for a Git subcommand that exited unsuccessfully.
fn git_failure(command: &'static str, output: &Output) -> RepositoryError {
    RepositoryError::Git {
        command,
        detail: format!(
            "exited with {}: {}",
            output.status,
            surfaced(String::from_utf8_lossy(&output.stderr).trim())
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;
    use std::sync::atomic::{AtomicBool, Ordering};

    #[test]
    fn a_directory_that_vanishes_during_the_walk_is_skipped() {
        let root = tempfile::tempdir().expect("temp dir");
        let objects = root.path().join("objects");
        fs::create_dir(&objects).expect("objects");
        let done = AtomicBool::new(false);
        std::thread::scope(|scope| {
            scope.spawn(|| {
                while !done.load(Ordering::Relaxed) {
                    for name in 0..64 {
                        fs::create_dir(objects.join(format!("{name:02x}"))).expect("creates");
                    }
                    for name in 0..64 {
                        fs::remove_dir(objects.join(format!("{name:02x}"))).expect("removes");
                    }
                }
            });
            let walks: Vec<_> = (0..500)
                .map(|_| refuse_links_under(root.path(), &objects))
                .collect();
            done.store(true, Ordering::Relaxed);
            for walk in walks {
                walk.expect("a vanished directory is not an error");
            }
        });
        symlink("elsewhere", objects.join("link")).expect("links");
        assert!(matches!(
            refuse_links_under(root.path(), &objects),
            Err(RepositoryError::UnsafeStorage { .. })
        ));
    }

    #[test]
    fn only_a_missing_entry_is_skipped() {
        let root = tempfile::tempdir().expect("temp dir");
        let missing = root.path().join("missing");
        assert!(matches!(
            unless_gone(fs::read_dir(&missing), &missing),
            Ok(None)
        ));
        let file = root.path().join("file");
        fs::write(&file, "").expect("writes");
        assert!(matches!(
            unless_gone(fs::read_dir(&file), &file),
            Err(RepositoryError::Io { .. })
        ));
    }
}
