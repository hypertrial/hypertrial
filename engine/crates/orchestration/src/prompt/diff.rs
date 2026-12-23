//! The unified diff of one changed file, as the checks-change request sends it (O96). The diff is the request's text, so it
//! is built from the snapshots' bytes alone and has no other input.

use super::PromptError;
use crate::ports::Included;
use hypertrial_contracts::RelPath;
use hypertrial_repository::{FileChange, RepositoryError, Snapshot};
use similar::TextDiff;

/// The lines of unchanged text shown on each side of a change.
const CONTEXT_LINES: usize = 3;

/// What a changed file gives the request.
#[derive(Debug)]
pub enum Unified {
    /// The file's diff, as a part of the request.
    Diff(Included),
    /// The text is the same on both sides, such as a mode change or a pure rename. Nothing is sent.
    Unchanged,
    /// One side of the file is not UTF-8, so it has no text diff. Nothing is sent. The caller lists the file, as the build's
    /// inventory lists a file it cannot read.
    NotText(RelPath),
}

/// The diff of one file of a change. A file that was added diffs against nothing, and so does a file that was removed, and
/// their headers name `/dev/null` on the missing side. A rename keeps the bytes and the mode, so it has no text diff. The
/// headers of the other files name them with `a/` and `b/`.
pub fn unified(
    base: &Snapshot,
    changed: &Snapshot,
    change: &FileChange,
) -> Result<Unified, PromptError> {
    let (path, before, after) = match change {
        FileChange::Added(path) => (path, Some(String::new()), text(changed, path)?),
        FileChange::Removed(path) => (path, text(base, path)?, Some(String::new())),
        FileChange::Modified(path) => (path, text(base, path)?, text(changed, path)?),
        // A rename, and any variant this match does not yet read, has no diff here.
        _ => return Ok(Unified::Unchanged),
    };
    let (Some(before), Some(after)) = (before, after) else {
        return Ok(Unified::NotText(path.clone()));
    };
    if before == after {
        return Ok(Unified::Unchanged);
    }
    let old_name = match change {
        FileChange::Added(_) => "/dev/null".to_owned(),
        _ => format!("a/{path}"),
    };
    let new_name = match change {
        FileChange::Removed(_) => "/dev/null".to_owned(),
        _ => format!("b/{path}"),
    };
    let diff = TextDiff::from_lines(before.as_str(), after.as_str())
        .unified_diff()
        .context_radius(CONTEXT_LINES)
        .header(&old_name, &new_name)
        .to_string();
    Ok(Unified::Diff(Included::new(
        path.clone(),
        None,
        diff.into_bytes(),
    )))
}

/// The text of a file of a snapshot, whole, or `None` when it is not UTF-8.
fn text(snapshot: &Snapshot, path: &RelPath) -> Result<Option<String>, PromptError> {
    match snapshot.read_source(path.as_str(), None) {
        Ok(source) => Ok(Some(source.text)),
        Err(RepositoryError::NotUtf8 { .. }) => Ok(None),
        Err(error) => Err(error.into()),
    }
}

#[cfg(test)]
mod tests {
    use super::{Unified, unified};
    use hypertrial_contracts::RelPath;
    use hypertrial_repository::{FileChange, Snapshot};

    /// Two snapshots, each copied from a directory of the given files (path, bytes).
    fn snapshots(
        base: &[(&str, &[u8])],
        changed: &[(&str, &[u8])],
    ) -> (tempfile::TempDir, Snapshot, Snapshot) {
        let dir = tempfile::tempdir().expect("a temporary directory");
        let mut made = Vec::new();
        for (name, files) in [("base", base), ("changed", changed)] {
            let source = dir.path().join(format!("{name}-source"));
            for (path, bytes) in files {
                let path = source.join(path);
                std::fs::create_dir_all(path.parent().expect("a parent")).expect("the directory");
                std::fs::write(path, bytes).expect("the file");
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

    /// The text of a diff part, or the test fails when the file has no diff.
    fn diff_text(result: Unified) -> String {
        let Unified::Diff(part) = result else {
            panic!("the file has a diff: {result:?}");
        };
        String::from_utf8(part.bytes().to_vec()).expect("text")
    }

    #[test]
    fn an_added_file_and_a_removed_file_have_a_diff() {
        let (_dir, base, changed) =
            snapshots(&[("pkg/old.py", b"x = 1\n")], &[("pkg/new.py", b"y = 2\n")]);
        let added = diff_text(
            unified(&base, &changed, &FileChange::Added(path("pkg/new.py"))).expect("the diff"),
        );
        assert!(
            added.starts_with("--- /dev/null\n+++ b/pkg/new.py\n"),
            "{added}"
        );
        assert!(added.contains("+y = 2\n"), "{added}");
        let removed = diff_text(
            unified(&base, &changed, &FileChange::Removed(path("pkg/old.py"))).expect("the diff"),
        );
        assert!(
            removed.starts_with("--- a/pkg/old.py\n+++ /dev/null\n"),
            "{removed}"
        );
        assert!(removed.contains("-x = 1\n"), "{removed}");
    }

    /// A modified file's diff reads from version A to version B: a line only in A is `-`, one only in B is `+`, and three
    /// unchanged lines on each side of a change are shown as context.
    #[test]
    fn a_modified_file_reads_from_the_base_with_its_context() {
        let (_dir, base, changed) = snapshots(
            &[("pkg/m.py", b"a = 1\nb = 2\nc = 3\nd = 4\n")],
            &[("pkg/m.py", b"a = 1\nb = 5\nc = 3\nd = 4\n")],
        );
        let text = diff_text(
            unified(&base, &changed, &FileChange::Modified(path("pkg/m.py"))).expect("the diff"),
        );
        assert!(text.contains("--- a/pkg/m.py\n+++ b/pkg/m.py\n"), "{text}");
        assert!(text.contains("\n-b = 2\n+b = 5\n"), "{text}");
        assert!(text.contains("\n a = 1\n"), "{text}");
    }

    /// A file whose bytes are the same on both sides has no diff, so a mode change alone and a rename are not sent. The bytes
    /// are the same whatever the mode, since the diff reads only bytes.
    /// The hunk of a change in the middle of a longer file has three lines of context before and after it, and no more (N5).
    #[test]
    fn a_hunk_has_exactly_three_lines_of_context_on_each_side() {
        let base = b"a = 1\nb = 2\nc = 3\nd = 4\ne = 5\nf = 6\ng = 7\nh = 8\n";
        let changed = b"a = 1\nb = 2\nc = 3\nd = 4\ne = 50\nf = 6\ng = 7\nh = 8\n";
        let (_dir, base, changed) = snapshots(&[("pkg/m.py", base)], &[("pkg/m.py", changed)]);
        let text = diff_text(
            unified(&base, &changed, &FileChange::Modified(path("pkg/m.py"))).expect("the diff"),
        );
        assert!(
            text.ends_with("\n b = 2\n c = 3\n d = 4\n-e = 5\n+e = 50\n f = 6\n g = 7\n h = 8\n"),
            "{text}"
        );
        assert!(!text.contains(" a = 1\n"), "{text}");
    }

    #[test]
    fn a_change_of_mode_only_is_not_sent() {
        let (_dir, base, changed) = snapshots(
            &[("pkg/same.py", b"z = 3\n")],
            &[("pkg/same.py", b"z = 3\n")],
        );
        let modified = FileChange::Modified(path("pkg/same.py"));
        assert!(matches!(
            unified(&base, &changed, &modified).expect("the diff"),
            Unified::Unchanged
        ));
        let renamed = FileChange::Renamed {
            from: path("pkg/same.py"),
            to: path("pkg/moved.py"),
        };
        assert!(matches!(
            unified(&base, &changed, &renamed).expect("the diff"),
            Unified::Unchanged
        ));
    }

    /// A file that is not UTF-8 has no diff and is reported, for the added and the modified case (S4).
    #[test]
    fn a_file_that_is_not_utf8_is_reported_and_has_no_diff() {
        let latin = b"# caf\xe9\nx = 1\n";
        let (_dir, base, changed) = snapshots(
            &[("pkg/text.py", latin)],
            &[("pkg/text.py", b"x = 2\n"), ("pkg/new.py", latin)],
        );
        let modified = unified(&base, &changed, &FileChange::Modified(path("pkg/text.py")))
            .expect("the file is reported, not an error");
        assert!(
            matches!(modified, Unified::NotText(ref p) if p.as_str() == "pkg/text.py"),
            "{modified:?}"
        );
        let added = unified(&base, &changed, &FileChange::Added(path("pkg/new.py")))
            .expect("the file is reported, not an error");
        assert!(
            matches!(added, Unified::NotText(ref p) if p.as_str() == "pkg/new.py"),
            "{added:?}"
        );
    }
}
