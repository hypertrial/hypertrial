//! Discovery is limited to one private, revision-specific directory beside the state.
use super::{PathBuf, Result, Scope};
use std::fs;
use std::io::ErrorKind;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

fn private(path: &Path) -> Result<bool> {
    let meta = match path.symlink_metadata() {
        Ok(meta) => meta,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(e.into()),
    };
    if !meta.is_dir() || meta.permissions().mode() & 0o077 != 0 || path.canonicalize()? != path {
        return Err("a private, unaliased case directory is required".into());
    }
    Ok(true)
}

pub(super) fn case_dirs(scope: &Scope) -> Result<(Vec<PathBuf>, Option<fs::File>)> {
    crate::commands::valid_target(&scope.target).map_err(|e| e.message)?;
    let state = scope.state.canonicalize()?;
    let mut name = state
        .file_name()
        .ok_or("state needs a directory name")?
        .to_owned();
    name.push(".hypertrial-cases");
    let mut root = state.with_file_name(name);
    if !private(&root)? {
        return Ok((vec![], None));
    }
    crate::commands::reject_source_overlap(&root, &scope.source)?;
    for segment in [scope.target.as_str(), scope.revision.as_str()] {
        root.push(segment);
        if !private(&root)? {
            return Ok((vec![], None));
        }
    }
    // Retain the shared directory lock until the caller finishes validating
    // this inventory. A cooperating publisher needs the exclusive lock.
    let guard = fs::File::open(&root)?;
    guard.try_lock_shared()?;
    let mut dirs = vec![];
    for entry in fs::read_dir(root)? {
        let path = entry?.path();
        if dirs.len() >= 256 || !private(&path)? {
            return Err("incomplete or oversized local case inventory".into());
        }
        dirs.push(path);
    }
    dirs.sort();
    Ok((dirs, Some(guard)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::{DirBuilderExt, symlink};
    #[test]
    fn only_the_current_private_directory_is_read() -> Result<()> {
        let _serial = crate::JOURNAL_PROCESS_TEST.lock().unwrap();
        let tmp = tempfile::tempdir()?;
        let root = tmp.path().canonicalize()?;
        let state = root.join("state");
        let source = root.join("source");
        fs::create_dir(&state)?;
        fs::create_dir(&source)?;
        let revision = "a".repeat(40);
        let mut scope = Scope::parse(&[
            "api".into(),
            state.into(),
            "queue".into(),
            revision.clone().into(),
            "a".repeat(64).into(),
            "--repo".into(),
            source.clone().into(),
        ])?;
        assert!(case_dirs(&scope)?.0.is_empty());
        let cases = root.join("state.hypertrial-cases");
        assert!(!cases.exists());
        let here = cases.join("queue").join(revision);
        let mut builder = fs::DirBuilder::new();
        builder.recursive(true).mode(0o700);
        for name in ["second", "first"] {
            builder.create(here.join(name))?;
        }
        symlink(&source, cases.join("other"))?;
        assert_eq!(
            case_dirs(&scope)?.0,
            vec![here.join("first"), here.join("second")]
        );
        let (_, inventory) = case_dirs(&scope)?;
        let publisher = fs::File::open(&here)?;
        assert!(publisher.try_lock().is_err());
        drop(inventory);
        publisher.try_lock()?;
        assert!(case_dirs(&scope).is_err());
        drop(publisher);
        scope.source = here.join("first");
        assert!(case_dirs(&scope).is_err());
        scope.source = source.clone();
        let alias = here.join("alias");
        symlink(&source, &alias)?;
        assert!(case_dirs(&scope).is_err());
        fs::remove_file(alias)?;
        fs::set_permissions(here.join("first"), fs::Permissions::from_mode(0o755))?;
        assert!(case_dirs(&scope).is_err());
        Ok(())
    }
}
