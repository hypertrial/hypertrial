//! Pinned checkout, source reading, symbol resolution for subjects, and applying a change to revision 1.
//!
//! This crate reads a Git work tree and the files of a snapshot. It never writes to the target repository and never
//! runs target code. Its outputs are deterministic: the same inputs give the same bytes, digests and lists.
//!
//! The main entry points are [`Repository`] (open, pin, export), [`Snapshot`] (read source, digest),
//! [`SymbolIndex`] (list and resolve symbols, for any [`Language`]) and [`apply_change`] (compare a changed tree with
//! a snapshot). The crate's `README.md` states its guarantees and limits.

#![warn(missing_docs)]

mod change;
mod error;
mod git;
mod index;
mod language;
mod lines;
mod python;
mod snapshot;

pub use change::{Change, ChangeSource, FileChange, SymbolChange, SymbolChangeKind, apply_change};
pub use error::{PathRefusal, RepositoryError};
pub use git::Repository;
pub use index::{Resolution, SymbolIndex, Unresolved};
pub use language::{Alias, Definition, FileFault, Language, Scan, SymbolKind};
pub use python::Python;
pub use snapshot::{FileEntry, Origin, Snapshot, SourceText};
