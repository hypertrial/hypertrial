//! The language interface. A language names the files it reads, and turns the text of one file into the definitions
//! and bindings it makes. The index and the change code know nothing else about a language, so a language is added by
//! one implementation of [`Language`].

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
    /// Whether the definition is a property: a method marked `@property`, or a part of a property chain (a setter, getter
    /// or deleter). A property is read as an attribute, so no call names one.
    pub property: bool,
    /// The explicit base classes of a class, as dotted text, in order. A base that is not a dotted name is an empty
    /// string. Empty for other kinds.
    pub bases: Vec<String>,
    /// The names a class's methods assign on their first parameter, as `<receiver>.<name>`, sorted and unique. Empty for
    /// other kinds.
    pub instance_attributes: Vec<String>,
    /// Whether a decorator the engine does not recognize applies. Known decorators are `staticmethod`, `classmethod`,
    /// `overload`, `property`, `cached_property`, and a setter, getter or deleter part of a chain. The decorator may
    /// change what the name is, or, on a class, its constructor and bases.
    pub unknown_decorator: bool,
    /// Whether a method of a class calls `setattr` or uses `__dict__`, so that an instance may carry attributes the
    /// scanner does not see. False for other kinds.
    pub dynamic_attributes: bool,
    /// The file that defines it.
    pub path: RelPath,
    /// The lines the definition spans, decorators included, 1-based and inclusive. A definition built from several
    /// parts (a property's getter and setter, or overloads with their implementation) spans all of them.
    pub lines: LineRange,
}

/// How a statement binds a name.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum BindingRole {
    /// A `def`, `class` or module, which binds its name to the definition.
    Definition,
    /// An import that binds the name to `target`, such as a re-export.
    Import {
        /// The symbol the import binds the name to.
        target: Symbol,
    },
    /// An assignment, which binds the name to a value that is not a definition.
    Assignment,
}

/// One binding of a qualified name, in the order the file makes it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Binding {
    /// The qualified name bound.
    pub symbol: Symbol,
    /// How it is bound.
    pub role: BindingRole,
    /// The file that binds it.
    pub path: RelPath,
    /// The line of the binding, 1-based.
    pub line: u32,
    /// Whether the binding sits inside a branch or loop (`if`, `try`, `with`, `for`, `while`, `match`) rather than
    /// running whenever its block does.
    pub conditional: bool,
}

/// A place in a file the language could not read. A file with a fault is not compared by symbol in a change.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileFault {
    /// The file.
    pub path: RelPath,
    /// The line of the fault, when there is one.
    pub line: Option<u32>,
    /// What went wrong.
    pub message: String,
}

/// One token of a file, for comparing bodies without their comments and layout.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Token {
    /// The line the token starts on, 1-based.
    pub line: u32,
    /// How deeply the token is nested in blocks: the number of open indented blocks before it.
    pub depth: u32,
    /// The token's kind and text, in a stable form.
    pub text: String,
}

/// What a language reads from one file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Scan {
    /// The module the file defines, when its path names one. Set even when the file faults.
    pub module: Option<Symbol>,
    /// The definitions in the file, in source order.
    pub definitions: Vec<Definition>,
    /// The bindings the file makes at runtime, in source order.
    pub bindings: Vec<Binding>,
    /// Places the language could not read. A fault does not stop the other definitions from being listed.
    pub faults: Vec<FileFault>,
    /// The lines of the module's star imports. A star import binds names the scan does not read, from its line on.
    pub star_import_lines: Vec<u32>,
    /// The values the file assigns, as far as the scan reads them, in source order.
    pub values: Vec<Value>,
    /// Constructs that can give a name a value the scan does not read. A file the scan could not read in full is one.
    pub hazards: Vec<Hazard>,
}

/// A value a file assigns, as far as the scan reads it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Value {
    /// A name the value is, as written, such as `Stale.refresh`, `self._tick` or `Queue`. A name bound in the enclosing
    /// function's parameters is a local, so it is not recorded.
    Name(String),
    /// A value the scan cannot read as names, such as the result of a call, which may be any object.
    Unknown,
}

/// A construct that can give a name a value the scan does not read, so the scan of the package is not complete.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hazard {
    /// The file that holds the construct.
    pub path: RelPath,
    /// The line of the construct, 1-based.
    pub line: u32,
    /// What the construct is, in words.
    pub what: &'static str,
}

/// A source language that the repository crate can index.
///
/// Implementations must be deterministic: the same text gives the same scan, in the same order. They must not run
/// the code they read, and must finish within bounded stack and time on hostile input, since an abort cannot be
/// caught.
pub trait Language {
    /// A short fixed name for the language, such as `python`.
    fn name(&self) -> &'static str;

    /// Whether a file of the snapshot, by its path, is read by this language.
    fn recognizes(&self, path: &RelPath) -> bool;

    /// Reads the text of one file that [`Language::recognizes`] accepted.
    fn scan(&self, path: &RelPath, text: &str) -> Scan;

    /// The tokens of the file that count for a change: no comments, no blank lines, and no layout that carries no
    /// meaning. A file the language cannot tokenise yields the tokens before the failure.
    fn significant_tokens(&self, text: &str) -> Vec<Token>;
}
