//! Stage S0: the inventory. No model is called. The revision is pinned and exported, its symbols are indexed, and each file
//! is classified by its role: `tests/` holds tests, `*.md` and `*.rst` are documents, and a `.py` file of the package is
//! code.

use super::BuildError;
use crate::validate::subjects::defining_file;
use hypertrial_contracts::{RelPath, Revision, SourceRole, Symbol};
use hypertrial_repository::{Python, Repository, RepositoryError, Snapshot, SymbolIndex};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

/// The revision exported and indexed, with the files of the target by role. The exported tree is borrowed: its owner keeps
/// it, so the build holds it while the inventory is in use.
#[derive(Debug)]
pub struct Inventory<'a> {
    /// The pinned revision.
    pub revision: Revision,
    /// The exported tree.
    pub snapshot: &'a Snapshot,
    /// The symbols of the snapshot.
    pub index: SymbolIndex,
    /// The role of each file the build sends to the model. Files of other kinds are absent.
    pub roles: BTreeMap<RelPath, SourceRole>,
    /// The package under test.
    pub package: String,
    /// Files with a role that were skipped, with the reason. They are listed in the report and never sent.
    pub skipped: Vec<(RelPath, String)>,
}

impl<'a> Inventory<'a> {
    /// Indexes `snapshot` of `revision` and classifies its files for `package`.
    pub fn of(
        revision: Revision,
        snapshot: &'a Snapshot,
        package: &Symbol,
    ) -> Result<Self, BuildError> {
        let index = SymbolIndex::build(snapshot, &[&Python]).map_err(repository_error)?;
        let mut roles = BTreeMap::new();
        let mut skipped = Vec::new();
        for (path, _) in snapshot.files() {
            if let Some(role) = role_of(package.as_str(), path) {
                // A file that is not UTF-8 text cannot be sent or cited. It is skipped and listed, and the build goes on.
                match snapshot.read_source(path.as_str(), None) {
                    Ok(_) => {
                        roles.insert(path.clone(), role);
                    }
                    Err(error) => skipped.push((path.clone(), error.to_string())),
                }
            }
        }
        Ok(Self {
            revision,
            snapshot,
            index,
            roles,
            skipped,
            package: package.as_str().to_owned(),
        })
    }

    /// The code files of the package, in path order.
    pub fn code_files(&self) -> Vec<RelPath> {
        self.files_with(SourceRole::Code)
    }

    /// The documents and tests, in path order.
    pub fn document_and_test_files(&self) -> Vec<RelPath> {
        self.roles
            .iter()
            .filter(|(_, role)| **role != SourceRole::Code)
            .map(|(path, _)| path.clone())
            .collect()
    }

    /// The file that defines `symbol`, when it resolves.
    pub fn file_of(&self, symbol: &Symbol) -> Option<RelPath> {
        defining_file(&self.index, symbol)
    }

    fn files_with(&self, role: SourceRole) -> Vec<RelPath> {
        self.roles
            .iter()
            .filter(|(_, found)| **found == role)
            .map(|(path, _)| path.clone())
            .collect()
    }
}

/// Pins `requested` and exports it to `<scratch>/<revision>`. An existing directory there is removed first, since it is this
/// build's own export from an earlier run. Returns the pinned revision and its snapshot.
pub fn export(
    repo: &Path,
    requested: &str,
    scratch: &Path,
) -> Result<(Revision, Snapshot), BuildError> {
    let repository = Repository::open(repo).map_err(repository_error)?;
    let revision = repository.pin(requested).map_err(repository_error)?;
    let out: PathBuf = scratch.join(revision.as_str());
    match fs::symlink_metadata(&out) {
        Ok(_) => fs::remove_dir_all(&out).map_err(|source| BuildError::Scratch {
            path: out.clone(),
            source,
        })?,
        Err(source) if source.kind() == std::io::ErrorKind::NotFound => {}
        Err(source) => {
            return Err(BuildError::Scratch {
                path: out.clone(),
                source,
            });
        }
    }
    fs::create_dir_all(&out).map_err(|source| BuildError::Scratch {
        path: out.clone(),
        source,
    })?;
    let snapshot = repository
        .export(&revision, &out)
        .map_err(repository_error)?;
    Ok((revision, snapshot))
}

/// The role of a file, from its path: a document, a test, or code of the package.
pub fn role_of(package: &str, path: &RelPath) -> Option<SourceRole> {
    let text = path.as_str();
    if text.ends_with(".md") || text.ends_with(".rst") {
        return Some(SourceRole::Doc);
    }
    if !text.ends_with(".py") {
        return None;
    }
    if text.split('/').any(|part| part == "tests") {
        return Some(SourceRole::Test);
    }
    let unprefixed = text.strip_prefix("src/").unwrap_or(text);
    if unprefixed.starts_with(&format!("{package}/")) {
        return Some(SourceRole::Code);
    }
    None
}

/// A repository error as a build error. An entry the snapshot cannot hold is named by its path.
fn repository_error(error: RepositoryError) -> BuildError {
    match error {
        RepositoryError::UnsupportedEntry { path, kind } => BuildError::UnsupportedEntry {
            path,
            kind: kind.to_owned(),
        },
        other => BuildError::Repository(other),
    }
}
