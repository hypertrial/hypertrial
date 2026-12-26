# Hypertrial v2 handoff: Phase 2A, from Claude Code to Codex

Refreshed on 2026-12-26, when the owner stopped the work at a checkpoint to move it to Codex. Earlier versions are in git history. This is a snapshot. When it disagrees with the code or with a later document, they are right.

Read first, in this order: [`AGENTS.md`](../AGENTS.md), [`PROJECT_AGENT.md`](../PROJECT_AGENT.md), this file, then in [the Phase 2 brief](v2-phase-2.md) the part from "The harder practice test" to "Set B replaces set A for the next gate". For how it was measured: [the evidence](v2-phase-2-evidence.md). For the whole: [the plan](v2-plan.md) and [the orchestration design](v2-orchestration.md) with its Open decisions table. The private hand-over is outside the repository; the owner has it. It holds the file locations, the digests and the list of closed files. Read it before you open anything outside this repository.

## Where things stand

- **The engine** is at `84a69b11`. It builds a claims network for a small Python target, rechecks a change, writes new checks for changed code, and calls Claude or OpenAI (`gpt-6.1-terra`, effort `xhigh`).
- **Gate 2A is not passed.** The engine half on set A stopped at 12 of 21 runs. Set B replaces set A for the next gate. It is unopened, and its plan is paused. Nothing else in Phase 2 starts.
- **As a finder of defects the engine is not developed further**, by the rule of the harder practice test. One plain read of the change by the same model found 8 of 8 harder defects and 5 of 5 easier ones, for about $0.06 and $0.02 a read. The engine found 4 of the 5 easier ones.
- **Its last open use is keeping checks.** The 40 checks stored with the base showed 0 of the 8. The 23 checks kept by an earlier review caught 4 of 8, exactly the least that passes, and none failed on the two harmless changes.
- **The paid part of the last small test:** done. The engine reviewed one harmless change, committed in a private clone, and kept 25 checks (1 dropped, 5 not expressible). It ended normally, gave no finding on that change, and cost $0.590431. **The ten free runs and the marking are not started**, so nothing is known yet on whether these 25 checks catch the defects. Figures and digests: "Part 2 so far" in [the brief](v2-phase-2.md).

## Next step

1. First the read-only start check of the private hand-over. Then wait until the owner says that Codex takes over. Until then: no `ten.sh`, no use of the VM, no writing.
2. The owner decides who marks, before the ten runs, so that the choice cannot follow the findings. So far Claude agents marked the work of an OpenAI model. If OpenAI's agents mark it, record that change first.
3. Read point 2 of "one last small test of kept checks" in the brief. Its rules were fixed before the paid review and are not changed now.
4. The paid review ended as that rule requires. Make the ten free runs with `ten.sh`, one at a time (about an hour, no model, $0), then the marking. Neither has started.
5. Bring the owner the result and one recommendation. If the test is not passed, the recommendation is to stop building the engine and keep the plain read. A pass would only give kept checks a place beside the read.

Not decided by anyone yet: whether the engine work stops, and whether set B is ever run.

## Rules that are easy to get wrong

[The plan](v2-plan.md) holds the full rules on merging, spend and what waits for the owner. **Two of them do not hold for Codex until the owner says so:** that spend within an approved phase limit needs no further approval, and that the orchestrating agent merges accepted pull requests itself. So: no paid call without a new yes, even though the $60 of Phase 2A is not used up, and no merge.

- **What Codex may do is for the owner to confirm:** merging reviewed work, any paid call, and opening any sealed file. What an agent opens is sent to its provider. The owner allowed files of waiting-queue and ledger to be sent to OpenAI. That was not asked for set B.
- **Checks by risk.** Documents and practice results get one independent review and one round of fixes. Engine code, sealed cases, spending and gate results get a full review and a separate verification.
- **Cheap tests first.** Before a build of more than two hours, write down the result that would drop it, and run the cheapest test that could give it. If a fix still needs special cases after two reviews, simplify.
- **One approval per stage, and one-page results.**
- **Separate roles.** The agent that wrote a change never reviews or verifies it. Reviewers and verifiers never fix code. Verify only after a clean review, on the exact tip with `main` merged in.
- **One writer per file.** Each writer has its own worktree, scratch directory and `CARGO_TARGET_DIR`.
- **Spend.** No paid call without the owner's yes. The approval for the last test covered one paid review of at most $1.50, and it is used. The evaluator charges a discarded build its full budget.
- **Runner.** Docker runs only in the Colima VM `hypertrial-runner` (context `colima-hypertrial-runner`), one agent at a time. Do not stop or reconfigure it, and do not remove containers, volumes or images an agent did not create. Building pinned images in it is allowed since 2026-12-22. Target code never runs on the host.
- **Read-only inputs.** `../waiting-queue` is never modified. Engine implementers do not read `../hypertrial-targets-eval`, which holds sealed cases.
- **Credentials.** Agents never read keys, tokens or credential files, and never answer or cause a Keychain question. Live OpenAI runs use `--credentials keychain`, read by the engine itself. The engine file of the paid runs is not copied, rebuilt or signed again for a live run, because the Keychain permission may hang on that file.
- **Never in a public place:** what a sealed case holds, or which case is of which kind.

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
- Tests marked `#[ignore]` in `runner` and `adapters` need the runner VM. Those in `repository` need `HYPERTRIAL_WAITING_QUEUE`. Never run `model/tests/live_probe.rs`: it reads a credential and spends real money.

## Running the evaluator

- `htev` finds the target beside its own checkout, as `../waiting-queue`. A checkout made elsewhere needs that path.
- A build that is killed, for example by closing the laptop, writes no base record. `--engine-resume` then refuses it, and `--engine-discard` is the only route. A build that stops by itself can be resumed.
- Live runs need the laptop open. The rerun took about 2 hours 15 minutes from its restart, one run at a time.
- `htev eval run` exits 0 when a run is recorded as an error. Read the run's status, not the exit code.
- `revise` runs no search. With a model it judges Sources Disagree only as part of its step for new checks, and only when a document or a test changed. Without a model it does not.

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

- The result of the last small test, and then whether the engine work stops.
- The open questions on set B at the end of Phase 2A in [the brief](v2-phase-2.md), only if set B is ever run.
- Whether a claim that was approved only by delegation can block. The orchestrator recommended no.
- The items marked "For the owner" that are still open in [the orchestration design](v2-orchestration.md).

## Housekeeping

Agent worktrees are under `.claude/worktrees/`. Look inside one before removing it, and never run `git worktree prune`. The files of the paid runs and the evaluator's folders are kept outside the repository. `v2-2a-fix-blocked` holds one unfinished, unused edit; ask the owner before removing it.
