# Hypertrial v2 handoff: end of the first orchestration session

Written 2026-12-19 by the agent that orchestrated Phase 1 up to this point, and revised 2026-12-20 for `aa72550`, for the agent that takes over. It records state that the other documents do not: what is merged, what is left of Phase 1, what was not checked, and which decisions wait for the owner. It is a snapshot. When it disagrees with the code or with a later document, they are right.

Read first, in this order: [`AGENTS.md`](../AGENTS.md), [`PROJECT_AGENT.md`](../PROJECT_AGENT.md), [the plan](v2-plan.md), [the Phase 1 brief](v2-prototype.md), [the orchestration design](v2-orchestration.md) with its Open decisions table, then the README of each crate under `engine/crates/` (`publication` has none).

## Who does what

- The owner asked on 2026-12-19 that Phase 2 onward run in a new session with an Opus 5.5 orchestrator at medium effort, and that the first session be retired. The cut-over point was the merge of the run manifest and stored reports (#267), so the rest of Phase 1 below is also the new session's.
- The orchestrator plans, decomposes, integrates and decides. It delegates implementation, debugging, tests, review and verification to separate agents, as the owner's orchestration policy and [the plan](v2-plan.md#how-every-change-is-made) say. The agent that wrote a change never reviews or verifies it. Reviewers and verifiers never fix code.

## Rules the owner set

These come from [the plan](v2-plan.md) and from the owner's instructions during the first session. The plan does not state every clause below. The ones that are easiest to get wrong:

- **Merging.** The orchestrator merges its own pull requests that touch only `engine/`, `ui/` or `docs/`, once accepted: an independent code review with every must-fix closed, a verifier's acceptance of the exact tip commit after `main` is merged in, and a passing hosted check. Merge as soon as that holds. Do not stack accepted pull requests. Report each merge in one or two lines.
- **Waits for the owner.** Anything touching v1 (`src/hypertrial`, `duke/`, their tests), CI configuration, `tests/test_lean_ci.py`, `AGENTS.md` or `PROJECT_AGENT.md`; anything in another repository; tags; anything that spends model credit.
- **Spend.** One supervised live call has been made, on 2026-12-19, through the `ant` sign-in, at a cost of $0.0014 (see [the Phase 1 brief](v2-prototype.md#phase-1-cap-model-and-live-call)). The dollar cap bounds spent plus reserved: a call whose worst case exceeds what remains is refused before it is sent, but a reply that reports more usage than was reserved can spend past it. The owner's cap for Phase 1 is $60; later phases have none yet. For Phase 1 the owner was asked once, with an estimate, for the cap and for one supervised live call.
- **Parallel work.** Up to eight agents. Each writer has its own worktree and its own directories. Two agents never write the same files.
- **Runner.** Docker runs only in the Colima VM `hypertrial-runner` (context `colima-hypertrial-runner`). One agent at a time uses it. Do not stop or reconfigure it, pull or build images, or remove containers, volumes or images an agent did not create. Target code never runs on the host.
- **Read-only inputs.** `../waiting-queue` is never modified. Engine implementers do not read `../hypertrial-targets-eval`, which holds the evaluator's sealed material.
- **Design decisions** are made by the build, recorded in the brief or design document with the reason, and listed for the owner. They are not blocked on the owner.

## What is on `main`

The Rust workspace is under `engine/` (toolchain pinned in `engine/rust-toolchain.toml`). All of this is merged:

| Crate | State |
| --- | --- |
| `contracts` | Records, validation, canonical bytes and digests, sentences |
| `repository` | Pinned checkout, Python symbol index, applying a change |
| `runner` | Docker through Colima, read-only target, limits, a fake for tests |
| `adapters` | Python trace harness with failing control and witness, and stubbed runs for the search |
| `model` | Gateway, Claude provider, pricing, budget reservation, transfer log, a fake provider. Never run against the real provider |
| `evidence`, `decision` | Results and gaps; pure decision rules |
| `orchestration` | Store, `verify`, build stages S0 to S9, check and revise loops, engine report, run manifest, reports read back from the store, pass-bar arithmetic, an offline end-to-end test |
| `cli` | `build`, `revise`, `check`, `verify`, `version`, `report` (#269) |
| `publication` | Empty |

`main` was at `613cb67` when this was first written; this revision reflects `aa72550`. The last comment on most merged pull requests (#249 to #267) records what was verified on its tip and what was not. #249, #250 and #252 have no comment.

## Gates

The repository's gate for `engine/` is `make check`: `cargo fmt --check`, clippy with warnings denied, `cargo check` and `cargo test`. Verifiers in the first session ran these from `engine/`, with the pinned `cargo` on `PATH`. The last one is not part of `make check`:

```bash
cargo fmt --all --check
cargo clippy --all-targets --locked -- -D warnings
cargo test --locked --no-fail-fast
RUSTDOCFLAGS="-D warnings" cargo doc --no-deps --locked
```

- The hosted check does not run `cargo`. The verifier's recorded run on the exact commit is the gate, and its result goes on the pull request.
- The hosted check does run `git diff --check` and compiles every tracked `*.py` outside `duke`. Run `git diff --check origin/main HEAD` before pushing. A fixture that is deliberately invalid Python must not end in `.py`.
- The adapters' host tests run `harness.py` with the `python3` on `PATH`, and fail, not skip, when it is missing. In the first session they also failed when `python3` resolved to the system Python 3.9. The repository states no minimum version.
- Tests marked `#[ignore]` in `runner` and `adapters` need the runner VM; those in `repository` need `HYPERTRIAL_WAITING_QUEUE`. Run the first kind in the one live lane when a change touches `runner` or `adapters`.

## What is left of Phase 1

In order. Each is its own pull request.

1. **CLI `report`. Done in #269 (`1891d06`).** `report` prints the stored engine report for one revision, and `check` prints `EngineReport::from_check`.
2. **Spend estimate. Done.** The estimate was prepared on 2026-12-19 and kept outside the repository. The owner answered the same day: Phase 1 cap $60, build model `claude-opus-5-5`, and one supervised live call with a $1 cap. The basis, and a correction to the estimate's worst-case figures, are in [the Phase 1 brief](v2-prototype.md#phase-1-cap-model-and-live-call).
3. **The supervised live call. Run** on 2026-12-19, on engine `aa72550`, with the `ant` sign-in: one attempt, completed, $0.001404. Checklist items 3 (thinking behaviour), 4 (Sonnet and Haiku 5.5 echo), 6 (the price table against the published list, and cache prices) and 7 (zero-charge statuses) are still open. The results are in [the Phase 1 brief](v2-prototype.md#phase-1-cap-model-and-live-call).
4. **Wire the `ant` sign-in into the CLI live path. Not done at `aa72550`; next step.** At `aa72550`, `build --model-mode live` reads only the Keychain key. No production code constructs `Credential::Ant`; only tests do (the probe, `ant_credentials.rs`, and the unit tests in `credentials.rs`).
5. **Evaluation driver.** The mapping from the engine's reports to the evaluator's inputs lives in `hypertrial-targets-eval`. That is another repository, so the owner merges it.
6. **Before the comparison run.** Confirm that a degenerate implementation can survive the empty-requirement case, which is the Gaps bar's precondition. Freeze the engine commit, models, prices and cap in the Phase 1 brief.
7. **Comparison run and results.** Record every pass bar against the named commit, pass or fail, and write the answers to the brief's three questions. The owner tags `2.0.0-alpha.1` and decides whether to continue.

Phase 2's brief is drafted in [`v2-phase-2.md`](v2-phase-2.md) and not yet accepted by the owner. Notes for later phases are in [`v2-notes-lean.md`](v2-notes-lean.md) and [`v2-notes-go.md`](v2-notes-go.md).

## Not checked

- No build or check against a real model. The one live call is the supervised probe of 2026-12-19 (one attempt). Checklist items 3, 4, 6 and 7 of the model README's "Before the first live call" list are still open, as the brief records. Other model-side tests ran against the fake provider or a loopback stub.
- The Detection, Recheck cost and False findings bars are unmeasured. They need the runner and the model.
- On the real runner: a `revise`, and an outage in the middle of a build. A `build` through the CLI's production check adapter was run there once, with a scripted model.
- Real `SIGKILL` and torn writes. Crash tests kill in-process. Crashes at each step of a commit were last probed before reports were bound to heads, and the revise path's crash states were not probed.
- The code added in the last two fix rounds of #267 was verified but not read again by a code reviewer.
- Against the release binary: `--change-dir` overlaps, an unknown `--resume` on existing state, fake-key echo, the absence of a Keychain call, and exits 4 and 5 from `build`, `check` and `revise`. The crate's library-level tests cover these.
- `make verify` (which runs Duke's suite, Playwright included) and `scripts/verify-docker` have not been run since Phase 0. The v1 suites were not re-run on engine branches, which do not touch v1.
- The end-to-end test's defect step takes its failure from the scripted runner, not from the edit. It tests the plumbing, not detection.

## Known limits

- **Trust boundary of the store.** A completed stage's log is restored on resume without re-derivation, and a consistent rewrite of a head and its report passes `verify`. The defence is file permissions on the state directory.
- **Stub verdicts.** A hostile target that forges the reporter's output quietly can produce a false stub verdict. Not probed: a method wrapper that copies only `__qualname__`.
- **Symbolic links in a target** are a typed error.
- **A first log write that fails** is reported as a failed call, although nothing was sent.
- **Stores written before #267** are not migrated. No released version wrote one.

## Decisions waiting for the owner

None blocks work. The full list with reasons is the Open decisions table in [the orchestration design](v2-orchestration.md) and the decisions sections of the briefs. The ones most likely to be changed:

- `--max-dollars` caps the cumulative spend recorded for a target, not one invocation.
- Exit codes: 3 for a model-side stop that can be resumed, 4 for an unavailable runner, 5 for a command that reads a fault in the store, as `verify` reports it. `build --resume` exits 5 on an index line that is not a JSON object or that its reader refuses, and exits 1 on a run whose index has no complete line (no call was made). A torn last line of the index or journal is removed by the next append, which a resume's work makes, and the removal is printed as a notice (exit 0). A resume that appends nothing leaves the tear in place.
- A build over an existing head is refused.
- Stub runs execute only the check's body. A stub verdict is read from its call count, the body's outcome and whether the real subject ran, and counts only with its check's normal result.
- The strict readings of two bars: a search verdict that was not evaluated fails the Gaps bar, and Sources Disagree must name exactly the two documents.
- The end-to-end test reuses the build fixture rather than a new `tiny_queue` target (O61).
- Whether the judge runs as a separate process in `adapters`.
- Acceptance of the Phase 2 brief; tree-sitter for Go; the Lean axiom rule; hosted CI for the engine; the gap-cohort targets; the dollar cap for each phase after Phase 1 (Phase 1 is $60, decided 2026-12-19); blind reviewers.
- `hypertrial-targets-eval` pull request #9.

## Housekeeping

- Agent worktrees are under `.claude/worktrees/`. Those whose branches are merged can be removed.
- On 2026-12-20, 14,563 `hypertrial-*` directories from early test runs remained in the system temporary directory (about 3,800 when this was first written). They were not attributed to one agent, so they were not removed. The owner can delete them.
- Lessons that cost rounds in this session: a documentation sentence must be read against the code line it describes before it is written, and a claim about "every" or "only" must be checked case by case. Verifiers rejected several such sentences that the orchestrator wrote from inference.
