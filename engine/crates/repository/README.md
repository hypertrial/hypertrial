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
- **Never writes to the target.** Git runs only read-only subcommands (`rev-parse --show-toplevel`, `cat-file`,
  `ls-tree`) with `GIT_OPTIONAL_LOCKS=0`. An export must not overlap the repository, so it cannot write into it.
  Tests fingerprint `.git` and the work tree before and after.
- **Export.** Writes regular files only, with the executable bit kept. Symbolic links and submodules in the tree are
  refused before anything is written. The output must be missing or empty. Files are written read-only, and the
  snapshot holds no `.git`.
- **Digests.** A snapshot's digest is SHA-256 over one line per file in path order, `"<mode> <file SHA-256> <path>\n"`.
  It does not depend on where the snapshot sits, so a directory copy and a commit export of the same tree agree.
  Each file's digest is SHA-256 of its bytes, the form the contracts `Source` record needs.
- **Source reading.** `Snapshot::read_source` takes a normalised relative path and an optional inclusive 1-based line
  range. It refuses paths that are absolute, contain `..` or empty segments, name no file in the snapshot, or have a
  symbolic link on them (checked on disk, so a link planted after export is refused). It also refuses a file whose
  bytes no longer match the recorded digest, and text that is not UTF-8. The result carries the whole file's digest.
- **Symbols (Python).** `SymbolIndex` lists every module, class, function and method with its file and line range.
  Resolution takes a `Symbol` and returns exactly one `Definition`, or `Unresolved` with a reason: no such symbol,
  several definitions (ambiguous), conflicting re-exports, or a module whose file does not parse. Names are never
  guessed.
- **Faults.** A file that does not parse, or is not UTF-8, is reported in `faults()` with its line where the parser
  gives one. It defines no symbols. Nothing panics on bad input.
- **Change.** `apply_change` exports or copies the changed tree, then reports: files added, removed, modified or
  renamed, and symbols added, removed or with a changed body. The lists are in a fixed order. An identical tree gives
  `Change::is_empty()`.
- **Determinism.** No clock, no network, no randomness. The same inputs give the same bytes, digests and lists.

## Git and the environment

The crate shells out to `git`. The child environment is cleared, and only `PATH` is kept. It then sets `LC_ALL=C`,
`GIT_CONFIG_NOSYSTEM=1`, `GIT_CONFIG_GLOBAL=/dev/null`, `GIT_TERMINAL_PROMPT=0`, `GIT_PAGER=cat`,
`GIT_NO_REPLACE_OBJECTS=1`, `GIT_NO_LAZY_FETCH=1` and `GIT_OPTIONAL_LOCKS=0`. It passes `-c core.hooksPath=/dev/null`,
`--no-pager` and `--no-replace-objects`. No hook runs, since none of the subcommands runs hooks. Stderr is discarded,
and failures are reported by exit status.

**Minimum Git version: not established.** The crate was tested only with Git 2.54.0. Older versions are untested.

## Parser choice and its limits

Python is parsed with `rustpython-parser` 0.4.0, which is pure Rust, so no target code runs and no C toolchain is
needed. Its AST gives byte ranges, and its errors give offsets. It was chosen over `tree-sitter-python` because it is
pure Rust. `ruff_python_parser` was not used: crates.io marks it as an internal component of Ruff, and its latest
release there is 0.0.25. `rustpython-parser` 0.4.0 was the latest version on crates.io when this crate was written,
so its maintenance is a risk to watch.

- **Syntax.** It accepts PEP 695 generics (`class C[T]`) and `type` statements. It rejects newer syntax with a
  syntax-error fault: PEP 696 type-parameter defaults, PEP 758 unparenthesized `except A, B:`, and PEP 750 template
  strings. Such a file is reported, not skipped silently.
- **Module names come from paths.** A leading `src/` is dropped. Each directory and the file stem form a dotted name,
  and `__init__.py` names its package. No `sys.path`, namespace-package or import-root search is done. A `.py` file
  whose path is not a module name (for example, a hyphen in a name) defines no symbols and is not reported.
- **Definitions.** A definition's range runs from its first decorator to the end of the statement. Methods are defined
  in class bodies. A nested function is qualified by its enclosing function (`mod.f.inner`). Definitions inside
  `if`, `try`, `with`, `for`, `while` and `match` count as well. Two definitions with one name are `Ambiguous`.
  Assignments and class attributes are not symbols.
- **Re-exports.** Only top-level `from X import a [as b]`, absolute or relative, is followed. `import x as y`,
  star imports, and imports inside a block are not. Re-exports are followed by name, up to a fixed number of hops.
- **Names.** A symbol must be ASCII identifiers. A definition with a non-ASCII name faults its file.

## Change detection

- A symbol's body is its own lines: a definition's range without the lines of definitions nested inside it. So
  a changed method changes the method only, not its class. Moving lines without changing text is not a change.
- Module definitions span whole files. They are left out of symbol changes, since the file change already reports
  them.
- A renamed symbol is one removed symbol and one added symbol. There is no similarity matching.
- A file rename is reported only when the mode and bytes are identical. Two empty files are indistinguishable, so
  one of them can pair with another removed empty file.
- A file that does not parse on either side has its symbols left out of symbol changes. A fix that adds symbols to a
  file that was broken is therefore not reported as added symbols. The fault and the file change are reported.
- A changed tree given as a directory must hold no `.git` entry, and no symbolic link, special file or unusual name.

## Limits

- **Object integrity.** Git's object contents are not re-hashed against their IDs. Git's own errors are the only check.
- **Memory.** Files are read whole. There is no size limit, so one very large file uses that much memory.
- **Empty directories** are not part of a snapshot, and so not of its digest.
- **Re-export cycles and ambiguity** are reported as unresolved, not followed past a fixed number of hops.
- **No language but Python** is implemented. Go is added by implementing `Language` (Phase 5).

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
temporary folders, and need `git` on `PATH`. The test `waiting_queue_enqueue_resolves_at_the_pinned_revision` runs
against a real checkout of `waiting-queue` at revision `246b8b2` only when `HYPERTRIAL_WAITING_QUEUE` names that
checkout. Otherwise it prints why it skipped and passes.
