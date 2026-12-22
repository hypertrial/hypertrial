# Phase 3 Lean backend: design notes

> Phase numbers, as of 2026-12-22: this is Phase 6 (Lean and trust graph) in [the plan](v2-plan.md), and the schema freeze it mentions is Phase 5, after the Iceberg-Go replay (Phase 4). Sections below keep the old numbers.

Investigation notes, 2026-12-19, read-only. Not a specification: the Phase 3 brief decides. Guesses are marked.

## Consequences for earlier phases

- **Schema freeze (Phase 2).** A check's `body`, `failing_control` and `witness` are typed as traces (`engine/crates/contracts/src/nodes.rs`, `engine/crates/contracts/src/parse.rs`), so a proof has nowhere to put its statement, solution, theorem and axiom policy. Make `body` a tagged union in the serialized contracts lane before the Phase 2 schema freeze. Otherwise adding Lean changes the record schema, and the plan's test that adding Lean changes no record schema cannot pass.
- **Runner output.** The v2 runner returns only stdout and stderr, with no output files. Lean's `.olean` and `.ndjson` artifacts must therefore travel on stdout (recommended here) or all steps must share one container. The default output cap is 1 MiB per stream (`engine/crates/runner/src/request.rs`, maximum 1 GiB), so stdout carriage also needs a raised cap. Settle this before other crates depend on the runner's output shape.
- **Runner limits.** Limits must be configurable up to v1's proof limits (2 CPUs, 3072 MiB, 128 pids, 384 MiB work tmpfs). The runner defaults are 1 CPU and 1024 MiB.

## Method

Nothing was written and no network was used. Paths are repository-relative. Guesses are marked.

## 1. What v1 does end to end
- **Inputs** (`src/hypertrial/proof_checker.py:460-474`, `src/hypertrial/audit/execute.py:814-831`): an approved Lean source (statement with `:= by sorry`), a solution source, the theorem name, allowed imports and permitted axioms. Sources are capped at 1 MB UTF-8 and the timeout at 120 s (`:424-429`).
- **Pipeline** (`_judge`, `:298-409`): the host drives each step in a fresh container.
  1. Parse both sources against the source policy (`:309-319`).
  2. Compile with `lean -o`, export the `.olean` to NDJSON, and replay it with `leanchecker` (`:321-351`).
  3. Audit the two exports (`:361-379`).
  4. Run `lake comparator` on the exports (`:387-400`).
- **Verdict**: it comes only from exit codes plus a JSON status (`_accept`, `:269-279`). The returned tar must hold exactly the declared regular files within their caps (`_unpack`, `:155-177`).
- **Hygiene**:
  - Imports are limited to `Init`, `Std` and `Lean` (`src/hypertrial/proof_lean.py:105`).
  - The approved file may hold only `def`, `inductive`, `structure` and theorems ending in exactly `:= by sorry`, from an allowlist of syntax kinds (`:28-32`, `:148-150`).
  - Submissions are limited to allowlisted command kinds (`:57`), so `#eval`, `macro`, `elab`, `syntax`, `initialize` and `axiom` commands are refused.
  - Screened atoms are `unsafe`, `run_tac`, `by_elab`, `include_str`, `bv_check`, `native_decide`, `bv_decide` and `bv_decide?` (`:58`). Options are limited to `maxHeartbeats` and `maxRecDepth` (`:59`), and attributes to `simp`, `reducible` and `irreducible` (`:60`).
  - The environment audit refuses local axioms and unsafe roots (`:237-238`) and any axiom outside the policy (`:228`). The policy is hard-capped to `propext`, `Classical.choice` and `Quot.sound` (`:269`).
  - `sorryAx` is allowed only in approved holes other than the target (`:240`, `:276`).
- **Pinning**: Lean 4.35.0 comes from the official archive by SHA-256, with no elan, on a digest-pinned Debian base, as uid 65534 (`src/hypertrial/image_templates.py:39-40`, `:64-82`). The image must carry a label equal to the Dockerfile hash (`proof_checker.py:90-102`). The checker identity covers the image ID, a policy hash over module digests, and the limits (`:113-142`), and is re-checked after the run (`:435`).
- **Limits**: 2 CPUs, 3072 MiB, 128 pids, a 384 MiB work tmpfs (`:37`, `:228`).
- **Trusted**: the Lean kernel replay, lean4export 3.1.0 (`src/hypertrial/proof_lean.py:173`), Lake's comparator and axiom check, the container, and the Python driver (`src/hypertrial/proof_checker.py`). A model, the Discriminator, confirms that a statement says what the obligation says (`docs/design.md:96`, `:110`).

## 2. What carries over and what must change
- **A model-written proof is code that executes.** Elaboration runs tactics, `simp` and `decide` at compile time, and unscreened Lean could run arbitrary IO.
- **Containment**: keep v1's two layers.
  - The pinned parser allowlist runs before any elaboration.
  - Every `lean`, `lake` and `leanchecker` call runs only through `Runner::run`. That gives no network, a read-only root, no capabilities, uid 65534, an image by ID that is never pulled, and resource limits (`engine/crates/runner/README.md`, its sections on the default create arguments and on the threat model).
  - Nothing a step prints decides the verdict except the pinned audit's exit code and status.
- **Carries over**: the three Lean helper sources nearly verbatim, the Dockerfile, the step order, the identity idea, and the test list in `tests/test_proof_checker.py:180-544`.
- **Must change**:
  - The v2 runner returns only stdout and stderr, with no output files, while v1 passes `.olean` and `.ndjson` between containers by tar. Either carry artifacts on stdout (the output cap goes to 1 GiB; v1 caps `.olean` at 128 MiB) or run all steps in one container. I recommend stdout, because fresh containers stop elaboration from tampering with later steps.
  - Limits must be raised from the runner defaults (1024 MiB, 1 CPU) to v1's.
  - `MAX_CONCURRENT_RUNS` is 1 (`engine/crates/runner/src/gate.rs`), so the serialized steps of each proof (10 for a submission, 6 for an approved-only check, counted from `_judge` in `src/hypertrial/proof_checker.py:298-409`) sit in the one live lane.
  - The plan's "trusted-base axioms allowed" contradicts v1's local-axiom ban and three-axiom cap. Allow axioms only from an owner-accepted trusted-base module, each mapped to a V2-026 node.

## 3. Checker interface
`engine/crates/adapters/src/lib.rs` and `engine/crates/orchestration/src/lib.rs` are still scaffolds, so nothing exists to conflict with. Proposed:

```rust
pub trait Checker {
    fn method(&self) -> Method;
    fn identity(&self, runner: &dyn Runner) -> Result<CheckerIdentity, CheckerError>;
    fn hygiene(&self, check: &Check, ctx: &CheckContext) -> Result<(), HygieneRefusal>;
    fn run(&self, check: &Check, ctx: &CheckContext, runner: &dyn Runner)
        -> Result<Observed, CheckerError>;
}
pub struct Observed { outcome: RunOutcome, control_outcome: RunOutcome, witness_reached: bool,
    artifact: Artifact, coverage: Coverage, correspondence: Correspondence, log_digest: Digest }
```

- Orchestration builds the `CheckResult` from `Observed`. Backends never write records and never see claims, so claim identity cannot depend on the backend.
- **A proof result fills today's fields with no change** (`engine/crates/contracts/src/result.rs:18-38`): `method=proof`, `artifact=model`, `coverage.degree=universal`, `correspondence=tested` or `assumed`, `outcome`, `log_digest`. `control_outcome` is a mutated model or weakened statement that must fail to prove. `witness_reached` is a proved satisfiability lemma for the hypotheses.
- **One contracts change is unavoidable, and it is on `Check`, not on the result.** `body`, `failing_control` and `witness` are typed `Trace` (`engine/crates/contracts/src/nodes.rs:221-233`, `parse.rs:486-493`). A proof has nowhere to put the statement, solution, theorem and axiom policy. Make `body` a tagged union in the serialized contracts lane before the Phase 2 freeze, or the plan's test that adding Lean changes no record schema cannot pass.
- The checker identity also has no field. Guess: put it in a log preamble covered by `log_digest`.

## 4. Hygiene gate, in order, all deterministic
1. Sources are UTF-8 and within the size cap.
2. The image ID and Dockerfile label match the pin.
3. The header imports are within the allowlist.
4. The approved file is in the definitional fragment.
5. The submission's command kinds, atoms, options and attributes are within the allowlists.
6. Compilation succeeds.
7. `leanchecker` replays the export.
8. There are no unsafe roots or local axioms, and the transitive axioms are within core plus the trusted base.
9. No `sorryAx` is reachable from the target.
10. The comparator confirms the solution's statement and definitions equal the approved ones.
11. The model file's digest equals the accepted model's.
12. The non-triviality rule holds (`docs/design.md:110`).

## 5. Shared executable model
- **A. Lean is the only model.** A pinned `Validate.lean` runs under `lean --run` in the Lean image and replays the trace JSON and the harness's observations against the model.
- **B. A data model with a Rust interpreter and a Lean generator.** This adds a trusted generator and two semantics.
- **C. Separate Rust and Lean models, compared by differential testing.** Two sources that can drift.
- **D. Extraction from the code.** Too heavy, and the target is Python.

I recommend A. It gives one source in v1's already-enforced fragment, its digest feeds both checks for staleness, and it honestly yields `correspondence=tested`. The cost is that trace validation needs the Lean image and a second run.

## 6. Image and toolchain
- Port v1's Dockerfile to `engine/crates/runner/images/lean`. Only `images/python` exists today.
- Requirements: `linux/arm64`, no `VOLUME`, built inside the VM (the build needs the network once), and referenced by image ID.
- No Mathlib. Core `simp`, `omega` and `decide` should suffice for queue bounds (guess).
- Size: about 1 to 2 GB unpacked (guess).
- `lean`, `lake` and `elan` are not installed locally, and there is no `~/.elan`. `z3` is in Homebrew. I did not check the VM's images.
- Guess: 4.35.0 may be stale by now. Re-pinning means re-verifying that `LeanExport`, `Lake.Check` and `leanchecker` still ship in the archive.

## 7. Smallest spike
Build the Lean image. Hand-write a bounded-FIFO model with a hand-proved size-at-most-capacity property. Push it through the v2 `Runner` with stdout as the artifact carrier, replay one trace fixture with `Validate.lean`, and submit one hostile solution (`#eval` or `initialize`). Record per-step wall time, peak memory, and image and export sizes.

**Three biggest unknowns**
1. Whether per-run overhead (volumes, `docker cp`, cleanup) across the 10 (submission) or 6 (approved-only) serialized steps is tolerable in the one live lane.
2. What deterministic rule replaces v1's model judgement that the statement matches the obligation, and how often models prove within the allowlist.
3. What a universal proof over the model is worth for the Python code, that is, the correspondence and the V2-025 refinement edge.

## Critical Files for Implementation
- `src/hypertrial/proof_checker.py`
- `src/hypertrial/proof_lean.py`
- `src/hypertrial/image_templates.py`
- `engine/crates/contracts/src/nodes.rs`
- `engine/crates/runner/src/request.rs`
