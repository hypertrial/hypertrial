# hypertrial-repository

The repository layer of the v2 engine: pinning a Git commit, exporting its tree as a read-only snapshot, reading
source from a snapshot, indexing and resolving symbols through a language interface, and applying a changed tree to
a snapshot. It is the `repository` crate of Phase 1 (`docs/v2-plan.md`, `docs/v2-prototype.md`).

**The API is unstable until the Phase 2 schema freeze** (`docs/v2-plan.md`). Types and names can change.

Unix only: file modes and permissions are Unix modes.

## What the crate guarantees

- **Pinning.** `Repository::pin` accepts only a full hash: 40 (or 64) lowercase hexadecimal digits. A short hash, a
  branch or tag name, `HEAD`, an expression such as `main~1`, and text with whitespace are refused before Git runs.
  The object must exist and be a commit (`UnknownRevision`, `NotACommit`). The working tree is never read, so a
  snapshot is always the committed tree, whatever the state of the checkout.
- **Opening.** `Repository::open` accepts only the top level of a non-bare work tree. A subdirectory, a bare
  repository or a plain folder is refused, so a path never silently opens an enclosing repository.
- **Objects come only from the named repository.** Before any object is read, a repository is refused
  (`UnsafeStorage`) when its `.git` is a file (a gitfile or a linked worktree), when it has object alternates
  (`objects/info/alternates` or `http-alternates`), or when its configuration names a partial clone
  (`extensions.partialClone`), a promisor remote (`remote.*.promisor`) or a partial-clone filter
  (`remote.*.partialclonefilter`). Git would otherwise fetch missing objects from elsewhere. A symbolic link at
  `objects/info`, `info`, `packed-refs`, `HEAD` or `config` inside `.git`, or at any depth under `objects` or `refs`, is
  refused for the same reason. The directories under `objects` and `refs` are walked on open and on export. An entry that Git
  removes during the walk is skipped.
- **Never writes to the target.** Git runs only read-only subcommands (`rev-parse --show-toplevel`, `config --list`,
  `cat-file`, `ls-tree`) with `GIT_OPTIONAL_LOCKS=0`. An export must not overlap the repository, so it cannot write
  into it. Tests fingerprint `.git` and the work tree before and after.
- **Export.** Writes regular files only. Symbolic links, submodules and any tree path with a `.git` component are
  refused before anything is written. The output must be missing or empty. Files are written read-only, and the
  snapshot holds no `.git`. A file is executable when its owner may execute it, Git's own rule, so a directory copy
  and a commit export of the same tree agree.
- **Size limits.** A file over `MAX_BLOB_BYTES` (16 MiB) or a snapshot whose files total over `MAX_SNAPSHOT_BYTES`
  (256 MiB) is refused with `BlobTooLarge` or `SnapshotTooLarge`. Sizes are checked before any byte is written, and
  a blob is streamed rather than allocated from Git's declared size.
- **Digests.** A snapshot's digest is SHA-256 over one line per file in path order, `"<mode> <file SHA-256> <path>\n"`.
  It does not depend on where the snapshot sits, so a directory copy and a commit export of the same tree agree.
  Each file's digest is SHA-256 of its bytes, the form the contracts `Source` record needs.
- **Source reading.** `Snapshot::read_source` takes a normalised relative path and an optional inclusive 1-based line
  range. It refuses paths that are absolute, contain `..` or empty segments, name no file in the snapshot, or have a
  symbolic link on them (checked on disk, so a link planted after export is refused). It also refuses a file whose
  bytes no longer match the recorded digest, and text that is not UTF-8. The result carries the whole file's digest.
- **Symbols (Python).** `SymbolIndex` lists every module, class, function and method with its file and line range.
  Resolution takes a `Symbol` and returns exactly one `Definition`, or `Unresolved` with a reason. Names are never
  guessed. See "Binding rules" below.
- **Faults.** A place that cannot be read is reported in `faults()` with its line where one is known, and the
  file's path is listed in `faulted_paths()`. Faults include: a file that does not parse, a file that is not UTF-8,
  a `.py` file whose path names no module, a definition whose name is not an ASCII identifier, and a file over the
  parser limits. Nothing panics or aborts on bad input.
- **Change.** `apply_change` exports or copies the changed tree, then reports files added, removed, modified or
  renamed, and symbols added, removed, changed or unknown. The lists are in a fixed order. An identical tree gives
  `Change::is_empty()`.
- **Determinism.** No clock, no network, no randomness. The same inputs give the same bytes, digests and lists.

## Git and the environment

The crate shells out to `git`. The child environment is cleared, and only `PATH` is kept. It then sets `LC_ALL=C`,
`GIT_CONFIG_NOSYSTEM=1`, `GIT_CONFIG_GLOBAL=/dev/null`, `GIT_TERMINAL_PROMPT=0`, `GIT_PAGER=cat`,
`GIT_NO_REPLACE_OBJECTS=1`, `GIT_NO_LAZY_FETCH=1` and `GIT_OPTIONAL_LOCKS=0`. It passes `-c core.hooksPath=/dev/null`,
`--no-pager` and `--no-replace-objects`. No hook runs, since none of the subcommands runs hooks. Stderr of the
`cat-file --batch` blob stream is discarded, and its failures are reported by exit status. Stderr of every other command
is kept and included in the error for a failed command. It is
limited to 512 bytes, and control characters are shown as `?`. Names taken from the target (tree paths) that appear in
an error are shown the same way.

**Minimum Git version: not established.** The crate was tested only with Git 2.54.0. Older versions are untested.

## Go package indexing

The `Go` language is an indexing component, not yet connected to orchestration or a Go execution harness. It uses
`tree-sitter` 0.25.10 and `tree-sitter-go` 0.25.0, both pinned. Building this crate now needs a C compiler. Parsing
does not execute target code. Inputs over 1 MiB and parses exceeding the parser progress bound are reported as faults.

- Scan `.go` files for the fixed `linux/arm64` configuration with cgo disabled. Exclude other OS/architecture filename
  variants, `_test.go`, hidden or underscore directories, `vendor` and `testdata`. Files with `//go:build` or
  `// +build` expressions are reported as faults until those expressions can be evaluated against a pinned toolchain.
- Name packages `go` followed by snapshot-relative directory components. An unrepresentable path or identifier is a
  fault. This namespace is internal to this index, not a Go import path. Collisions with Python modules in a combined
  index are reported as faults instead of silently selecting a definition.
- Index top-level functions, named types and methods, including pointer and generic receivers. Go named types use
  `GoType`, not Python's `Class`. Type aliases and package variables are bindings, not definitions. Missing members
  of types, interfaces and aliases are uncertain because fields and embedded/promoted methods are not indexed.
- A syntax fault, cgo import, unsupported constraint or conflicting package clause makes every sibling's symbols
  unresolved and removes their signatures. The source paths remain visible. Multiple definitions are ambiguous.
- Signatures retain a SHA-256 digest of each complete source line, including comments and layout, because Go inserts semicolons at line
  endings. A line shared by declarations belongs to each of them. Go outside-code comparison retains the entire file.
  This can report extra changes for a comment edit or a shared line. It must not hide a change because lines were merged.
- A package file exceeding 100,000 definition-by-line comparisons is faulted before signatures are built, bounding
  both comparison work and retained signature data.

## Parser choice and its limits

Python is parsed with `rustpython-parser` 0.4.0 (pinned exactly; its AST crate `rustpython-ast` is pinned to the same
version, with the `visitor` feature for finding walrus targets), which is pure Rust, so no target code runs and no C
toolchain is needed. Its AST gives byte ranges, and its errors give offsets. It was chosen over `tree-sitter-python`
because it is pure Rust. `ruff_python_parser` was not used: crates.io marks it as an internal component of Ruff, and
its latest release there is 0.0.25. `rustpython-parser` 0.4.0 was the latest version on crates.io when this crate was
written, so its maintenance is a risk to watch.

- **Syntax.** It accepts PEP 695 generics (`class C[T]`) and `type` statements. It accepts PEP 758 `except A, B:` and
  `except* A, B:` without parentheses when there is no `as`: the types of such a clause are wrapped in zero-width
  parentheses before parsing, so every range stays the file's own. A clause with `as` is still refused, as CPython
  refuses it. It rejects other newer syntax with a syntax-error fault: PEP 696 type-parameter defaults and PEP 750
  template strings. Such a file is reported, not skipped silently.
- **Parser limits.** A file is refused as a fault, before it is parsed, when it has more than 100,000 tokens
  (`MAX_TOKENS`), brackets nest deeper than 200, or indentation is deeper than 100. The walker that reads the parsed
  tree stops at 1,000 levels of statement nesting, which includes each `elif`, and reports one fault. Parsing runs on
  a thread with a 512 MiB stack, so the bounded inputs cannot overflow the default thread stack. A file over
  100,000 tokens (about 10,000 lines of dense code) is therefore not indexed.
- **Module names come from paths.** A file under `src/` is named relative to `src/`. Any other `.py` file is named
  relative to the snapshot root. So a flat layout (`pkg/mod.py`), a `src/` layout (`src/pkg/mod.py`) and several
  top-level packages all work. A directory and the file stem form a dotted name, and `__init__.py` names its
  package. Each part must be an ASCII identifier and the name must be a symbol; otherwise the file is reported as a
  fault and defines no symbols. A root-level `__init__.py` names nothing and is a fault. No `sys.path` search is done,
  and a namespace package is named by its path alone. A `src/` directory that is itself a package cannot be named
  (its files are named relative to `src/`).
- **Definitions.** A definition's range runs from its first decorator to the end of the statement. Methods are defined
  in class bodies. A nested function is qualified by its enclosing function (`mod.f.inner`). A definition inside a
  block (`if`, `try`, `with`, `for`, `while`, `match`) is inventoried. A symbol is at most 256 bytes; a name that makes
  a longer one is a fault that says so.
- **Same-name parts fold into one definition.** A property with its `setter`, `getter` and `deleter`, and an
  `@overload` set with its one plain implementation, are one symbol. Its span covers every part, so a change to any
  part is a change to the symbol. Parts in a block are not folded.
- **Definition fields for the checks.** A `Definition` has `property`, set for `@property`, `cached_property` (by name or
  as an attribute), and a setter, getter or deleter part of a chain. `bases` lists a class's explicit base expressions as
  dotted text, in order; a subscripted base (`Base[int]`) is the base it subscripts, and a base that is not a name or an
  attribute chain is an empty string. `instance_attributes` lists, sorted and unique, the names a class's methods assign on
  their first parameter (`<receiver>.<name>`), in their nested blocks but not in nested definitions. `unknown_decorator` is
  set when a decorator is not one the engine knows (`staticmethod`, `classmethod`, `overload`, the property parts). A
  folded chain has it if any part does. `dynamic_attributes` is set on a class whose method calls `setattr` or uses
  `__dict__`. The index resolves no base: the caller does. Fields other than `property` are empty or false for other kinds.
- **Imports.** `import a`, `import a.b as c`, and `from X import a [as b]` (absolute or relative) bind names, and a
  name bound by an import is followed to its target. Star imports bind nothing that can be seen, so they are not
  followed. A module with a star import or a module-level `__getattr__` makes a name it does not bind
  `Unresolved::DynamicModule`, not `NoSuchSymbol`. A name is also `DynamicModule` when a star
  import of its module comes after the name's last binding, since the star import may rebind it; a star import before the
  last binding does not. Several star imports of one module are read together, and a container that is `DynamicModule`
  makes its members `DynamicModule` too. Imports and assignments inside a function do not bind a module-level name.

## Binding rules

Module and class bodies bind names in file order. The binding forms are: `def`, `class`, `import`, `from ... import`,
assignment (including annotated with a value, and augmented), `for` and `with ... as` targets, `except ... as` names,
walrus targets in module- and class-level expressions, `del`, `match` captures and `type` aliases. An annotation with no
value does not bind. Names bound inside a function do not bind at module or class level. A `global` rebinding inside
a function is not followed; that is out of scope. A binding inside a block (`if`, `else`, `try`, `except`, loops,
`with`, `match`) is conditional, since the block may not run. Resolution of a name:

- A name with exactly one binding, which is unconditional, resolves to that binding. A definition resolves to
  itself, and an import resolves to its target.
- A name bound several times, all unconditional definitions and imports, resolves to the last binding, as Python
  does at runtime. So a def later rebound by an import resolves to the import's target.
- A name with a conditional binding is `Ambiguous` with reason `BoundInBranches`, even when that binding is its only
  one. A name rebound by an assignment, such as `f = wrap(f)`, `for f in ...` or `del f`, is `Ambiguous` with reason
  `RebindByAssignment`. A name bound in two files is `Ambiguous` with reason `SeveralFiles`. Each reports every
  binding, so nothing is chosen silently.
- A member of a class or function is `Ambiguous` when that class or function is. So `m.D.m` is ambiguous when `D` is
  bound in two branches, even though each `m` is unconditional inside its own `D`.
- The `else` branch of `if TYPE_CHECKING:` runs at runtime, so its bindings count. The `if` body does not bind.
- An assignment alone is `NotADefinition`, with its line.
- A `TYPE_CHECKING` body does not bind at runtime. Its `else` does.
- A name with no binding is looked up through a re-exported prefix, up to a fixed number of hops.
- A name in a faulted module that is not found is `ModuleDoesNotParse`, since the fault may have hidden it. A name
  with no binding in a module that is not faulted is `NoSuchSymbol`.

## Change detection

- A symbol's body is its token signature: the tokens the definition owns, with comments and blank lines dropped (they
  produce no token), and with the tokens of nested definitions left out. Each token is written with its nesting depth
  relative to the definition's first token, so a definition keeps its signature when it moves within the file, and a
  block keeps its shape. Docstrings are kept, so editing one changes its function. Re-indenting a block, and wrapping
  a line inside brackets, are not changes. A changed method changes the method only, not its class or a sibling.
  Adding a method marks the new method `Added` and not its class. Moving a definition, a method or a block is not a
  change.
- Module definitions span whole files. They are left out of symbol changes, since the file change already reports
  them.
- A re-export counts as changed when its target's definition changes or the target name changes. So a package that
  re-exports `helper` reports a change on the alias when `helper` changes or disappears.
- A renamed symbol is one removed symbol and one added symbol. There is no similarity matching.
- A file rename is reported only when the mode and bytes are identical. Two empty files are indistinguishable, so
  one of them can pair with another removed empty file.
- **Unknown.** A file that has a fault on either side, and that differs between the sides, reports each symbol it
  defines on either side as `SymbolChangeKind::Unknown`, with the fault in the change. An unknown symbol may or may
  not have changed. **Callers must treat `Unknown` as changed.** A file that is the same on both sides is not
  reported, whatever its faults.
- A changed tree given as a directory must hold no `.git` entry, and no symbolic link, special file or unusual name.

## Limits

- **Object integrity.** Git's object contents are not re-hashed against their IDs. Git's own errors are the only check.
- **Memory.** The size limits above bound each file and each snapshot. Each file is read once per index build.
- **Empty directories** are not part of a snapshot, and so not of its digest.
- **Re-export cycles and ambiguity** are reported as unresolved. A re-export chain that runs past the fixed number of hops, or cycles, is `Unresolved::TooManyHops`, not `NoSuchSymbol`.
- **Go execution and integration** are not implemented. The scanner has the conservative limits above; it does not
  resolve Go imports, type-check packages, evaluate build tags or model generated files. A production caller must not
  interpret unindexed code as checked. The engine continues to use Python until Go orchestration and a pinned harness
  are independently verified.

## What is left to other crates

- Records, sentences, digests of records and their validation: `hypertrial-contracts`.
- Running checks and traces, the trace harness: `adapters`. The Docker runner: `runner`.
- Claims, carry-over, orphans and Behavior Changed (matching a subject across revisions): `decision` and
  `orchestration`. This crate reports what resolves and what changed; it does not decide identity.
- Freshness, evidence and gap listing: `evidence` and `decision`.

## Using the output with the contracts crate

A `SourceText` gives a `Source` record its `path`, `lines` and `content_digest`. A snapshot whose origin is
`Origin::Commit(revision)` gives the record's `revision`. A `Definition` gives a `Claim`'s `subject` through its
`symbol`.

## Tests

`cargo test --locked` in `engine/` runs the crate's tests. They build fixture Git repositories and plain directories in
temporary folders, and need `git` on `PATH`.

Two tests use a real checkout of `waiting-queue` at revision `246b8b2`. They are ignored by default, and they fail when
run without the checkout, so they cannot pass by being skipped. Run them with:

```text
HYPERTRIAL_WAITING_QUEUE=/path/to/waiting-queue cargo test --locked -p hypertrial-repository --test waiting_queue -- --ignored --nocapture
```

`waiting_queue_one_off_numbers` prints the fault, definition and resolution counts and checks that the identical tree
gives an empty change.
