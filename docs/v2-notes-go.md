# Go targets in Phase 5: design notes

> Phase numbers, as of 2026-12-22: this is Phase 3 (Go support) in [the plan](v2-plan.md). The owner chose tree-sitter-go for the host parser on 2026-12-22 (see the plan's decisions), which settles the recommendation in section 2. Sections below keep the old numbers.

Investigation notes, 2026-12-19, read-only. Not a specification: the Phase 5 brief decides. Guesses are marked.

## Consequences for earlier phases

- **Symbols (Phase 5).** `Symbol` (`engine/crates/contracts/src/primitives.rs`) is dot-separated identifiers of at most 256 bytes, so it cannot hold a Go import path. The directory-based mapping in section 1 works without a contracts change. Recording import paths would need one.
- **Language trait (Phase 5).** The `Language` trait needs package context: a Go package is many files, and `go.mod` is needed for module names. The notes propose a signature change to `Language::scan` in `engine/crates/repository/src/language.rs`, which also touches Python. `SymbolIndex::add_scan` (`engine/crates/repository/src/index.rs`) must accept a package spread over several files.
- **Trace vocabulary.** The gaps in section 6 (`engine/crates/contracts/src/trace.rs`) go through the serialized contracts lane.
- **Parser choice (owner decision).** The notes recommend tree-sitter-go. That would break the repository crate's pure-Rust choice: `engine/crates/repository/README.md` records that `rustpython-parser` was chosen over `tree-sitter-python` because it is pure Rust, so no C toolchain is needed. The owner decides.

## Method

Read-only; nothing was run beyond `which go` / `go version` (host has go1.27.4 darwin/arm64). The Go targets were not inspected, so everything about their shape is a guess. Paths are repository-relative unless noted.

## 1. Symbols and the `Language` trait

**Blocking fact:** `Symbol` (`engine/crates/contracts/src/primitives.rs`) is dot-separated ASCII identifiers, at most 256 bytes. A Go import path (`github.com/apache/iceberg-go/table`) cannot be a symbol.

Proposed mapping, which avoids a contracts change:
- **Package:** the module-relative directory with `/` replaced by `.`, then `Type`, then `Method`, e.g. `table.Scan.PlanFiles`. Identity comes from the directory, not the `package` clause.
- **Non-identifier directory segments** (`iceberg-go`, `v2.1`) are a fault, as Python does for unnameable modules.
- **Root package** takes the `go.mod` module path's last element (guess; needs a decision).
- **Receivers:** pointer and value receivers both map to `pkg.T.M`; Go forbids the same method name on both.
- **Generics:** type parameters are dropped (`Stack[T].Push` becomes `pkg.Stack.Push`).
- **Unexported names** are indexed normally.
- **`internal/`** is just a path segment.
- **Build tags:** evaluate `//go:build` and `_GOOS_GOARCH` suffixes for one pinned configuration (linux/arm64, cgo off, pinned release tags) and record it. Otherwise per-platform twins become `Ambiguous::SeveralFiles`.
- **Excluded from definitions** (guess): `_test.go`, because `foo_test` shares the directory; also `vendor/`, `testdata/`, and `_`- or `.`-prefixed directories.
- **Other cases:** `func init()` may repeat, so fold it or make it unaddressable. `type A = B` is an `Import` binding. `var f = func…` is `Assignment`. Promoted methods of embedded types are `NoSuchSymbol` at first.

Per-file scanning is nearly enough for definitions. What breaks:
- `SymbolIndex::add_scan` (`engine/crates/repository/src/index.rs`) treats a module as one file. A Go package is many files, so its `Module` definitions and `faulted_modules` entry collide.
- Alias targets and nested modules need `go.mod`.

Minimal trait change:

```rust
pub struct ScanContext<'a> { pub siblings: &'a [RelPath], pub manifests: &'a [(RelPath, &'a str)] }
fn manifest(&self, _path: &RelPath) -> bool { false }            // Go: go.mod
fn scan(&self, path: &RelPath, text: &str, context: &ScanContext<'_>) -> Scan;
```

Also add `SymbolKind::Package` (many files, never `SeveralFiles`), `Type` and `Interface`; the enum is already `non_exhaustive`. Python ignores the context, so its change is a signature edit. The index needs a pre-pass for manifests and a multi-file `faulted_modules`.

## 2. Parsing without executing

Recommend **tree-sitter-go** on the host.
- It runs no target code, is error-tolerant (so definitions survive faults), and tracks new syntax.
- It breaks the crate's pure-Rust, no-C-toolchain choice, which is the stated reason `rustpython-parser` beat tree-sitter-python. That is an owner decision.
- Pure-Rust Go parsers looked stale on generics when I last knew them (guess; unverified, no network).
- `go list` / `go/parser` in the container is exact for build tags, but it makes the index depend on the runner VM, one run per snapshot, and a hostile `go.mod` reaching the toolchain. Use it only as a cross-check in tests.
- Keep the Python-style pre-scan bounds (tokens, nesting, big-stack thread).

## 3. The trace harness

Recommend **(a)**: an engine-written deterministic generator.
- **(b) Reflection over a registry** still needs generated code, cannot reach unexported names from outside the package, and cannot call uninstantiated generics.
- **(c) Yaegi** (guess, unverified) adds a third-party interpreter to the trusted base, lags on generics, cgo and unsafe, and does not run the real compiled code.

Shape of (a):
- Emit one in-package `zz_hypertrial_test.go` (`package foo`, so unexported names and `internal/` work).
- Inject it with `go test -overlay`, since `/snapshot` is read-only.
- Map every existing `_test.go` in that package to `""` in the overlay, so the target's `TestMain`, test `init`s and name collisions vanish.
- Keep the Python parent/child split: a pinned parent that never links target code reads the nonce on stdin, runs the test binary as a child, and judges facts.
- The adapters harness trait (`engine/crates/adapters/src/harness.rs`, in pull request #253, not yet on main) assumes one source file and one argv. Go needs generate, build, then run, so it needs either a pinned shell-free driver binary in the image or several staged files.

Semantics:
- **Constructors:** `pkg.NewQueue` as a step that binds the instance; `T.__init__` has no Go analogue. Struct literals only by zero value or scalar fields (guess).
- **Errors:** a non-nil last `error` return is `Raises`, matched by a sentinel symbol through `errors.Is`, or a type through `errors.As`.
- **Panics:** `recover` per step, reported as a distinct observation. `fatal error` and `os.Exit` kill the child, which becomes `error`.
- **Timeouts:** each step runs in a goroutine with a deadline. A stuck goroutine cannot be killed, so the parent kills the child.
- **Interfaces:** only through a concrete constructor.

"No model-written code executes" becomes a rule that every emitted token is engine-chosen or validated data:
- Identifiers must match `Symbol` and resolve in the index to a definition of the expected kind in the target package.
- Strings are emitted as engine-escaped literals (`strconv.Quote` equivalent, never raw or backtick); ints as decimal.
- No imports beyond a fixed list; no comments, so no `//go:` directives and no `import "C"`.
- The generator is pinned and digest-recorded, and generated source goes in the log.
- Residual risk: target `init()` runs at link time. That is acceptable, since the container is the boundary.

## 4. Coverage and `reached`

- Build with `-cover -covermode=atomic -coverpkg=<module>/...`.
- Have the driver call `runtime/coverage.WriteCountersDir` after each step, because an exit-time profile is lost on crash or kill.
- The pinned parent converts to a text profile. The host maps `file:line` blocks to symbols using the repository index's line ranges, so the engine names symbols, not the target.
- `reached` stays function-level, matching the Python harness's function-level tracing (pull request #253).
- Witness and failing control are two more generated drivers. They share one build cache only if all three runs share a container; today each run gets a fresh tmpfs, so that is three cold builds (see 5).

## 5. Runner image and limits

- **Image:** `images/go/Dockerfile`, same digest-pinned Debian base, Go tarball pinned by SHA-256, `GOTOOLCHAIN=local` so `go.mod` cannot request a download.
- **Environment:** `GOPROXY=off GOFLAGS=-mod=mod GONOSUMDB=* GOFLAGS+=-trimpath CGO_ENABLED=0 GOCACHE=/scratch/gocache`.
- **Dependencies:** the staging cap (256 MiB, 50,000 entries) rules out staging a module cache as inputs. Use `-mod=vendor` when the target vendors; otherwise a per-target derived image with `GOMODCACHE` and a warm read-only std/deps build cache baked in at image-build time, the only step with network. `GOFLAGS=-modcacherw` must be off.
- **Limits:** the defaults (1 CPU, 1024 MiB, 256 MiB scratch, 256 pids, 300 s) are too small for compile plus link. Guess for small targets: 4 CPUs, 4 GiB, 2 GiB scratch, 1024 pids, 600 s.
- **CGO:** refuse targets that require it in Phase 5.

## 6. Trace vocabulary gaps (`engine/crates/contracts/src/trace.rs`)

- Multiple returns `(T, error)` and `(v, ok)`.
- Non-scalar arguments and returns: slices, maps, structs, `[]byte`, `time.Duration`, `context.Context`.
- No floats; no int64 beyond 2^53 or uint64.
- Type arguments for generics.
- More than one instance per type, and passing a bound object as an argument (v1 had `$ref`).
- Panic versus error, wrapped-error matching, error message text.
- Observations through a method call or unexported field rather than an attribute.
- Concurrency (parallel steps, channels) and v1's `repeat` / `loop`.
- nil versus empty.

These changes go through the serialized contracts lane.

## 7. Iceberg-Go-sized modules

All guesses, from general knowledge of its dependency set (Arrow, cloud SDKs, gocloud):
- Module cache over 1 GiB and tens of thousands of files.
- Cold build of several minutes and multiple GiB of RAM at link.
- A cover-instrumented `-coverpkg=./...` build is worse.
- Three runs per check at `MAX_CONCURRENT_RUNS = 1` makes cold builds unaffordable.

Needed: a warm cache in the derived image, `-coverpkg` limited to the subsystem's packages, and one compiled test binary per package reused across checks, with the trace as data read by a generic generated dispatcher. That is a hybrid of (a) and (b).

Size limit recommendation (guess): one subsystem of at most 5 packages and about 15k non-test lines, warm build at most 120 s, peak at most 6 GiB, no cgo, no network or cloud at run time.

## 8. Smallest experiment and unknowns

**Experiment:** on `scheduler`, hand-write the file the generator would emit for one three-step trace with one error return and one unexported call. Run it in a hand-built Go image under the real runner flags (`--network none`, read-only snapshot, overlay, `GOPROXY=off`, non-root, tmpfs caches) with per-step coverage flush. Record build time, peak memory, scratch use, and whether `reached` maps to symbols. Then repeat the build step only on one Iceberg-Go package.

**Top unknowns:**
1. Whether overlay, offline modules and coverage all work together under the runner's read-only, non-root, tmpfs limits, and at what cost per check.
2. How much of real Go obligations scalar-only traces can express.
3. Whether tree-sitter (C) is acceptable in `repository`, and whether directory-based symbols survive non-identifier directory names in real targets.

## Critical Files for Implementation
- `engine/crates/repository/src/language.rs`
- `engine/crates/repository/src/index.rs`
- `engine/crates/contracts/src/trace.rs`
- `engine/crates/contracts/src/primitives.rs`
- The adapters harness trait (`engine/crates/adapters/src/harness.rs`, in pull request #253, not yet on main), with `engine/crates/runner/images/python/Dockerfile` as the image pattern
