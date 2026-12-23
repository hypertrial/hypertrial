//! The unified diff of one changed file, as the checks-change request sends it (O95). The diff is the request's text, so it
//! is built from the snapshots' bytes alone and has no other input.

use super::PromptError;
use crate::ports::Included;
use hypertrial_contracts::RelPath;
use hypertrial_repository::{FileChange, Snapshot};
use similar::TextDiff;

/// The lines of unchanged text shown on each side of a change.
const CONTEXT_LINES: usize = 3;

/// The diff of one file of a change, as a part of the request, or `None` when the text is the same on both sides. A file
/// that was added diffs against nothing, and so does a file that was removed. A rename keeps the bytes and the mode, so it
/// has no text diff. A mode change alone has none either, and is not sent. The headers name the file with `a/` and `b/`.
pub fn unified(
    base: &Snapshot,
    changed: &Snapshot,
    change: &FileChange,
) -> Result<Option<Included>, PromptError> {
    let (path, before, after) = match change {
        FileChange::Added(path) => (path, String::new(), text(changed, path)?),
        FileChange::Removed(path) => (path, text(base, path)?, String::new()),
        FileChange::Modified(path) => (path, text(base, path)?, text(changed, path)?),
        // A rename, and any variant this match does not yet read, has no diff here.
        _ => return Ok(None),
    };
    if before == after {
        return Ok(None);
    }
    let diff = TextDiff::from_lines(before.as_str(), after.as_str())
        .unified_diff()
        .context_radius(CONTEXT_LINES)
        .header(&format!("a/{path}"), &format!("b/{path}"))
        .to_string();
    Ok(Some(Included::new(path.clone(), None, diff.into_bytes())))
}

/// The text of a file of a snapshot, whole.
fn text(snapshot: &Snapshot, path: &RelPath) -> Result<String, PromptError> {
    Ok(snapshot.read_source(path.as_str(), None)?.text)
}

#[cfg(test)]
mod tests {
    use super::unified;
    use hypertrial_contracts::RelPath;
    use hypertrial_repository::{FileChange, Snapshot};

    /// Two snapshots, each copied from a directory of the given files (path, text).
    fn snapshots(
        base: &[(&str, &str)],
        changed: &[(&str, &str)],
    ) -> (tempfile::TempDir, Snapshot, Snapshot) {
        let dir = tempfile::tempdir().expect("a temporary directory");
        let mut made = Vec::new();
        for (name, files) in [("base", base), ("changed", changed)] {
            let source = dir.path().join(format!("{name}-source"));
            for (path, text) in files {
                let path = source.join(path);
                std::fs::create_dir_all(path.parent().expect("a parent")).expect("the directory");
                std::fs::write(path, text).expect("the file");
            }
            let snapshot =
                Snapshot::copy_directory(&source, &dir.path().join(name)).expect("the snapshot");
            made.push(snapshot);
        }
        let changed = made.pop().expect("the changed snapshot");
        let base = made.pop().expect("the base snapshot");
        (dir, base, changed)
    }

    fn path(text: &str) -> RelPath {
        RelPath::new(text).expect("a path")
    }

    #[test]
    fn an_added_file_and_a_removed_file_have_a_diff() {
        let (_dir, base, changed) =
            snapshots(&[("pkg/old.py", "x = 1\n")], &[("pkg/new.py", "y = 2\n")]);
        let added = unified(&base, &changed, &FileChange::Added(path("pkg/new.py")))
            .expect("the diff")
            .expect("an added file has a diff");
        let text = String::from_utf8(added.bytes().to_vec()).expect("text");
        assert!(
            text.contains("--- a/pkg/new.py\n+++ b/pkg/new.py\n"),
            "{text}"
        );
        assert!(text.contains("+y = 2\n"), "{text}");
        let removed = unified(&base, &changed, &FileChange::Removed(path("pkg/old.py")))
            .expect("the diff")
            .expect("a removed file has a diff");
        let text = String::from_utf8(removed.bytes().to_vec()).expect("text");
        assert!(text.contains("-x = 1\n"), "{text}");
    }

    #[test]
    fn a_change_of_mode_only_is_not_sent() {
        let (_dir, base, changed) =
            snapshots(&[("pkg/same.py", "z = 3\n")], &[("pkg/same.py", "z = 3\n")]);
        let modified = FileChange::Modified(path("pkg/same.py"));
        assert!(
            unified(&base, &changed, &modified)
                .expect("the diff")
                .is_none()
        );
        let renamed = FileChange::Renamed {
            from: path("pkg/same.py"),
            to: path("pkg/moved.py"),
        };
        assert!(
            unified(&base, &changed, &renamed)
                .expect("the diff")
                .is_none()
        );
    }
}
