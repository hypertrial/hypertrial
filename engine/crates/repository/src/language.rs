//! The language interface. A language names the files it reads, and turns the text of one file into the symbols it
//! defines. The index and the change code know nothing else about a language, so a language is added by one
//! implementation of [`Language`].

use hypertrial_contracts::{LineRange, RelPath, Symbol};

/// What a symbol names.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[non_exhaustive]
pub enum SymbolKind {
    /// A module: a file, or a package's `__init__.py`. Its range is the whole file.
    Module,
    /// A class.
    Class,
    /// A function, including one nested in another function.
    Function,
    /// A function defined directly in a class body.
    Method,
}

/// One definition of a symbol in a file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Definition {
    /// The qualified name, such as `waiting_queue.queue.WaitingQueue.enqueue`.
    pub symbol: Symbol,
    /// What the symbol names.
    pub kind: SymbolKind,
    /// Whether the definition is `async`.
    pub asynchronous: bool,
    /// The file that defines it.
    pub path: RelPath,
    /// The lines the definition spans, decorators included, 1-based and inclusive.
    pub lines: LineRange,
}

/// A name a module binds to another symbol, such as `waiting_queue.WaitingQueue` for a re-export.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Alias {
    /// The name as it is seen from outside.
    pub name: Symbol,
    /// The symbol it stands for.
    pub target: Symbol,
}

/// A file the language could not read. A faulted file defines no symbols, and the fault is reported, not hidden.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileFault {
    /// The file.
    pub path: RelPath,
    /// The line of the fault, when the parser gives one.
    pub line: Option<u32>,
    /// What the parser reported.
    pub message: String,
}

/// What a language reads from one file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Scan {
    /// The module the file defines, when its path names one. Set even when the file faults, so a fault can be
    /// attributed to the names it would have defined.
    pub module: Option<Symbol>,
    /// The definitions in the file, in source order. Empty when the file faults.
    pub definitions: Vec<Definition>,
    /// Names the file re-exports, in source order.
    pub aliases: Vec<Alias>,
    /// Why the file could not be read, if it could not.
    pub fault: Option<FileFault>,
}

/// A source language that the repository crate can index.
///
/// Implementations must be deterministic: the same text gives the same scan, in the same order. They must not run
/// the code they read.
pub trait Language {
    /// A short fixed name for the language, such as `python`.
    fn name(&self) -> &'static str;

    /// Whether a file of the snapshot, by its path, is read by this language.
    fn recognizes(&self, path: &RelPath) -> bool;

    /// Reads the text of one file that [`Language::recognizes`] accepted.
    fn scan(&self, path: &RelPath, text: &str) -> Scan;
}
