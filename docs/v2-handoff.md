# Hypertrial v2 handoff: Phase 1 to Phase 2

Refreshed on 2026-12-22, when the Phase 1 rerun was scored, for the session that runs Phase 2. The 2026-12-19 version is in git history. This is a snapshot. When it disagrees with the code or with a later document, they are right.

Read first, in this order: [`AGENTS.md`](../AGENTS.md), [`PROJECT_AGENT.md`](../PROJECT_AGENT.md), [the plan](v2-plan.md), [the Phase 2 brief](v2-phase-2.md), the results in [the Phase 1 brief](v2-prototype.md#rerun-results-against-cd885e6-2026-12-22), [the orchestration design](v2-orchestration.md) with its Open decisions table, then the README of each crate you change under `engine/crates/`.

## Where things stand

- **The engine** builds a claims network for a small Python target, rechecks a change against it, and reports. It has run end to end with the live model and the runner VM, but builds still stop often: in the rerun, two of three base builds stopped and one did not recover.
- **Phase 1's result.** Identity holds on the cohort. Detection fails: one of six seeded defects. Sources Disagree passes on a case that is not held out. False findings is not met as written: 6 of 6 completed runs were clean, but one run is an error and two were not run, and the bar needs 8 of 9. Gaps and Recheck cost are not measured.
- **Why Detection fails.** `revise` only reruns checks that already exist. Five of the six defects are in behaviour that no check exercises. New checks for changed code are the first work of Phase 2A, and nothing else in Phase 2 starts until Gate 2A passes.
- **The owner closed Phase 1 on 2026-12-22**, and the tag `2.0.0-alpha.1` (`6c9d290`) is pushed. Phase 2 has started.

## Start of Phase 2A

1. Diagnose the five silent cases from the stored networks, at no model cost, as [the plan](v2-plan.md#phase-2a-detect-defects-in-changed-code) says. These cases are now development cases, not held-out ones. The diagnosis needs evaluator material, so an engine implementer does not do it. The orchestrator passes on only what the design needs.
2. Fix the causes of stopped builds early. In the rerun, two of the three base builds stopped at the checks stage: one on a schema minimum, one on the output limit of 8,192 tokens. One could not be recovered, and that cost ten rechecks counting its own no-op change. Both fixes are in the brief under "Fix alongside".
3. Have a blind author write sets A and B before the new checks are designed in detail, so that the design cannot follow the cases.

## Rules that are easy to get wrong

[The plan](v2-plan.md) holds the full rules on merging, spend and what waits for the owner. One changed on 2026-12-22: accepted pull requests in `hypertrial-targets-eval` no longer wait for the owner.

- **Separate roles.** The agent that wrote a change never reviews or verifies it. Reviewers and verifiers never fix code. Verify only after a clean review, on the exact tip with `main` merged in.
- **One writer per file.** Each writer has its own worktree, scratch directory and `CARGO_TARGET_DIR`.
- **Spend.** The plan's limits are $60 for Phase 2A and $25 for Phase 2B. Each needs the owner's yes before the first call it pays for, and Phase 2A's was given on 2026-12-23. If Gate 2A looks likely to cost more than what is left of the $60, ask the owner before running it. The reserve needs the owner's yes. The evaluator starts a build only if a run's whole budget is left under its `--max-dollars`, and it charges a discarded build its full budget. Allow for that when setting the value.
- **Runner.** Docker runs only in the Colima VM `hypertrial-runner` (context `colima-hypertrial-runner`), one agent at a time. Do not stop or reconfigure it, and do not remove containers, volumes or images an agent did not create. Building pinned images in it is allowed since 2026-12-22. Target code never runs on the host.
- **Read-only inputs.** `../waiting-queue` is never modified. Engine implementers do not read `../hypertrial-targets-eval`, which holds sealed cases.
- **Credentials.** Live builds use `--credentials ant`, the owner's Console sign-in. Agents never read keys, tokens or credential files.

## Gates

`make check` is the repository's gate. Verifiers run these from `engine/`, with the pinned toolchain on `PATH`. The last one is not part of `make check`:

```bash
cargo fmt --all --check
cargo clippy --all-targets --locked -- -D warnings
cargo test --locked --no-fail-fast
RUSTDOCFLAGS="-D warnings" cargo doc --no-deps --locked
```

- The hosted check does not run `cargo`. The verifier's recorded run on the exact commit is the gate, and its result goes on the pull request.
- The hosted check runs `git diff --check` and compiles every tracked `*.py` outside `duke`. A fixture that is deliberately invalid Python must not end in `.py`.
- The adapters' host tests run `harness.py` with the `python3` on `PATH`. They fail when it is missing, and failed in the first session when it was the system Python 3.9.
- Tests marked `#[ignore]` in `runner` and `adapters` need the runner VM. Those in `repository` need `HYPERTRIAL_WAITING_QUEUE`.

## Running the evaluator

- `htev` finds the target beside its own checkout, as `../waiting-queue`. A checkout made elsewhere needs that path.
- A build that is killed, for example by closing the laptop, writes no base record. `--engine-resume` then refuses it, and `--engine-discard` is the only route. A build that stops by itself can be resumed.
- Live runs need the laptop open. The rerun took about 2 hours 15 minutes from its restart, one run at a time.
- `htev eval run` exits 0 when a run is recorded as an error. Read the run's status, not the exit code.
- `revise` runs no search and no Sources Disagree stage. Those are measured only by fresh builds.

## Not checked

Carried over from the first session's handoff of 2026-12-20, and not looked at again for this one unless a line says so:

- Real `SIGKILL` and torn writes. Crash tests kill in-process, and the revise path's crash states were not probed. Phase 2A changes that path. The rerun's one real kill, in the middle of a build, was discarded and not resumed, so it tested nothing here.
- The code added in the last two fix rounds of #267 was verified but not read again by a code reviewer.
- Against the release binary: `--change-dir` overlaps, an unknown `--resume` on existing state, fake-key echo, the absence of a Keychain call, and exits 4 and 5 from `build`, `check` and `revise`. The crate's library-level tests cover these.
- `make verify` and `scripts/verify-docker` have not been run since Phase 0, and the v1 suites were not re-run on engine branches.
- The end-to-end test's defect step takes its failure from the scripted runner, not from the edit. It tests the plumbing, not detection.

## Known limits

- **Trust boundary of the store.** A completed stage's log is restored on resume without re-derivation, and a consistent rewrite of a head and its report passes `verify`. The defence is file permissions on the state directory.
- **Stub verdicts.** A hostile target that forges the reporter's output quietly can produce a false stub verdict.
- **Symbolic links in a target** are a typed error.
- **A first log write that fails** is reported as a failed call, although nothing was sent.
- **Recorded spend is not confirmed against the published prices.** The Phase 1 brief says why cache reads are probably overstated.
- **Refactoring is untested.** No cohort case renames or moves code.

## Waiting for the owner

- The gate decision after Gate 2A, and a yes before that gate runs if it looks likely to cost more than what is left of the $60. ([The Phase 2 brief](v2-phase-2.md) and up to $60 for Phase 2A were approved on 2026-12-23.)
- Two readings of the bars. Phase 1 counts a `suspected[]` item for Sources Disagree, and the owner may read that bar more strictly. A search verdict that was not evaluated fails the Gaps bar.
- Installing and signing in to the `claude` CLI, before Gate 2A. The pre-G3 probe and both model baselines need it.
- The items marked "For the owner" that are still open in [the orchestration design](v2-orchestration.md).

## Housekeeping

Agent worktrees are under `.claude/worktrees/`. Look inside one before removing it, and never run `git worktree prune`. The rerun's files are kept outside the repository, with the first run's.
