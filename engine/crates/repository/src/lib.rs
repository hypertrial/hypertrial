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
mod go;
mod go_package;
mod index;
mod language;
mod lines;
mod move_candidates;
mod python;
mod snapshot;

pub use change::{
    Change, ChangeSource, FileChange, OutsideChange, SymbolChange, SymbolChangeKind, apply_change,
    code_changed_outside_definitions,
};
pub use error::{PathRefusal, RepositoryError};
pub use git::Repository;
pub use go::Go;
pub use go_package::{GoPackageError, GoPackageSelection, select_go_package};
pub use index::{AmbiguityReason, Resolution, SymbolIndex, Unresolved};
pub use language::{
    Binding, BindingRole, Definition, FileFault, Language, Scan, SymbolKind, Token,
};
pub use move_candidates::{MoveEntry, MoveReport, MoveStatus, python_move_candidates};
pub use python::{MAX_TOKENS, Python};
pub use snapshot::{FileEntry, MAX_BLOB_BYTES, MAX_SNAPSHOT_BYTES, Origin, Snapshot, SourceText};
