# Hypertrial v2 handoff, from Claude Code to Codex

Written on 2026-12-26, when the owner stopped the work at a checkpoint to move it to Codex. It replaces the shorter handoff of the same day. Earlier versions are in git history. This is a snapshot. When it disagrees with the code or with a later document, they are right.

It has three parts:

1. [**The handoff:**](#part-1-the-handoff) where things stand, what is done, what is left, and the rules.
2. [**The original plan, in full,**](#part-2-the-original-plan-of-2026-12-18-in-full) as the owner approved it on 2026-12-18.
3. [**The plan in force, in full,**](#part-3-the-plan-in-force-of-2026-12-22-in-full) which replaced it on 2026-12-22.

**Read first, in this order:** [`AGENTS.md`](../AGENTS.md), [`PROJECT_AGENT.md`](../PROJECT_AGENT.md), Part 1 of this file, then the private handover, then in [the Phase 2 brief](v2-phase-2.md) the part from "The harder practice test" to "Set B replaces set A for the next gate". The private handover is outside the repository, and the owner has it. It holds the file locations, the digests and the list of closed files. Read it before you open anything outside this repository.

## Part 1: the handoff

### In short

- **What v2 is.** A Rust engine that keeps a living, checked specification of a code base: claims about what the code should do, and executable checks for them. When the code changes, it reruns the checks, writes new ones for the changed code, and reports what broke. The plan leads to a replay of real Iceberg-Go history. That replay decides whether the last two phases are built, and 2.0.0 comes after them, with the owner's approval.
- **Where it is.** Phases 0 and 1 are closed. Phase 2A is built and measured, and **its gate is not passed**. Nothing after Phase 2A has started.
- **The main finding.** The engine has not found more defects than one plain read of the change by the same model, and it costs far more. By a rule fixed beforehand, it is not developed further as a finder of defects.
- **What is open.** One last use: keeping checks from one review and running them for free on later changes. Its last small test is half done. The ten free runs and the marking are left.
- **What comes after.** The owner decides whether the engine work stops. If it stops, most of the plan is not built. If it goes on, everything under [What is left](#what-is-left) applies.

### Next step

1. First the read-only start check of the private handover. Then wait until the owner says that Codex takes over. Until then: no `ten.sh`, no use of the VM, no writing.
2. Who marks is decided. On 2026-12-26, before any of the ten runs, the owner chose Claude ("Claude marks"). Codex judges no finding of this test.
3. Read the rules in [the brief](v2-phase-2.md), in two places: point 2 of "one last small test of kept checks", and the free test that it refers to ("Recommended: one free test of the kept checks" and the change recorded after it), which defines "shown", "false finding", "ordinary use" and the drop line. They were fixed before the paid review and are not changed now. **`step_changed` counts in this test.** It did not decide in the test of the five practice defects.
4. Codex makes the ten free runs with `ten.sh`, one at a time and with nothing else in the VM (about an hour, no model, $0). `ten.sh` was reviewed by reading only and has never run. The paid review before it is done and is never repeated. It ended normally, kept 25 checks (1 dropped, 5 not expressible) and gave no finding on the harmless change. Figures and digests: "Part 2 so far" in the brief.
   - *If the series stops for an outside cause* (the VM, the Mac), keep what is on disk and make the whole series once more, in a new folder.
   - *If the engine itself fails,* stop and ask the owner. Do not repeat that run.
5. Codex prepares the marking folders with the script named in the private handover, and tells the owner that the marking is ready. If no run gives a finding, there is nothing to mark, and the result is 0 of 8.
6. Two new Claude agents mark, each alone. A third settles what they differ on. Codex does not write in the marking folder meanwhile.
7. Codex makes the totals, writes the result into the brief, and brings the owner one recommendation.

**How the result is read.** The test is not passed when fewer than 4 of the 8 defects are shown, or when there is one false finding or more. Then the recommendation is to stop building the engine and keep the plain read. A pass gives kept checks a place beside the read, not instead of it.

### What is done

#### Phase by phase

| Phase | State | Result |
| --- | --- | --- |
| 0, setup | Done | The plan, the workspace under `engine/crates/`, and `make check` for the engine |
| 1, prototype on waiting-queue | Closed by the owner on 2026-12-22, tag `2.0.0-alpha.1` at `6c9d290` | Bars partly met, see below |
| 2A, detect defects in changed code | Built. **Gate not passed** (2026-12-25). Its one fix round is built, and its gate on set B is not run | See below |
| 2B, slim lifecycle and review page | Not started | |
| 3, Go support | Not started. Only the investigation notes exist ([Go](v2-notes-go.md)) | |
| 4, Iceberg-Go replay | Not started | |
| 5, schema freeze and web app | Not started | |
| 6, Lean proofs and trust graph, then 2.0.0 | Not started. Only the investigation notes exist ([Lean](v2-notes-lean.md)) | |

#### What the engine does today

The last change to the engine's code on `main` is `84a69b11` ([#320](https://github.com/hypertrial/hypertrial/pull/320)).

| Crate | What it holds |
| --- | --- |
| `contracts` | The records, their validation, canonical bytes and digests, and the sentences made from them |
| `repository` | Pinned snapshots, Python symbols, and changes applied to a revision |
| `adapters` | The pinned Python harness that runs a check written as data, with its failing control and witness |
| `runner` | One command in a locked-down container in the VM |
| `evidence`, `decision` | Results and gaps; the pure rules for claims, findings and what carries over |
| `model` | The Claude and OpenAI providers, streaming, prices, the spending limit and the transfer log |
| `orchestration` | The store, and the loops for `build`, `check`, `revise` and `report` |
| `cli` | The `hypertrial` command. [Its README](../engine/crates/cli/README.md) lists the commands, flags and exit codes |
| `one-shot` | `hypertrial-one-shot`, the plain read of a change by an OpenAI model ([specification](v2-one-shot-reader.md)) |
| `publication` | Empty, by plan |

It works on small Python packages. Nothing in v2 is released.

#### Phase 1 results (the rerun of 2026-12-22)

| Bar | Result |
| --- | --- |
| Records, Controls | Pass |
| Identity | Pass on two of three networks. Code that is renamed or moved is untested |
| Detection | Fail: 1 of 6 seeded defects |
| False findings | Not met as written: 6 of 6 completed runs were clean, and the bar needs 8 of 9 |
| Sources Disagree | Pass, on a case that was not held out |
| Gaps, Recheck cost | Not measured |

Full record: [the prototype brief](v2-prototype.md#rerun-results-against-cd885e6-2026-12-22).

#### Phase 2A, what was built

| Work | Where it was specified | Merged in |
| --- | --- | --- |
| Diagnosis of the five defects that Phase 1 missed | [Brief, Design](v2-phase-2.md#design) | #296 |
| Recovery from refused items and cut-off answers | O86, O87 | #297 |
| `revise` refuses a base from another harness; the obligation rule moved into `decision` | O88, O89 | #298 |
| Wider checks: repeats, assignments, lengths, lists, maps, bytes, kept results | O90, O91, O94 | #302, #303 |
| A changed revision is judged on the check's body | O92, O93 | #300, #302 |
| Choosing the claims that a change touches | O95 | #305 |
| New checks for changed code in `revise`, and Sources Disagree again on touched claims | O95 to O97 | #307, #310, #311 |
| Streamed replies; claims asked again over fewer files; newer `except` syntax | O98 to O100 | #306, #308, #309 |
| The OpenAI provider, and the plain read by an OpenAI model | O101 to O105 | #315, #316 |
| The fix round: cut-off pairs, lost questions, one break reported many times | O106 to O108 | #320 |

The O numbers are rows of [the orchestration design](v2-orchestration.md#open-decisions). The evaluator, in the private repository `hypertrial-targets-eval`, gained the change-based baselines for both targets, the two sealed sets A and B, the engine driver and the one-shot reader. It has no open pull request.

#### Phase 2A, what was measured

All of it is in [the brief](v2-phase-2.md), and how it was marked is in [the evidence](v2-phase-2-evidence.md).

| Test | Engine | Plain read by the same model (Terra) |
| --- | --- | --- |
| Set A, all of it (8 defects, 3 reads each) | Not run in full | 7 of 8, $0.27 for each confirmed defect |
| Set A, the four cases the engine ran (2 defects) | 1 of 2; 37 of its 50 findings untrue; $9.44 with its bases | 1 of 2; $0.49 |
| Five easier practice defects | 4 of 5; 11 of 25 findings untrue; about $0.60 a review | 5 of 5; no untrue claim; about $0.02 a read |
| Eight harder practice defects | Not run, because the reads missed nothing | 8 of 8, in 24 of 24 reads; about $0.06 a read |
| Kept checks: the 40 stored with the base | 0 of 8 harder defects, no false finding, $0 | |
| Kept checks: 23 from an earlier review, run by a script | 4 of 8, exactly the least that passes, no failure on two harmless changes, $0 | |
| Kept checks: 25 from the one paid review, $0.590431 | **Not yet known.** The ten runs are left | |

**Gate 2A.** The comparison half is complete: 108 runs, with the Opus read, the Haiku read and the tool-using agent each confirming 6 of 8 defects, or 7 with the flagged reports. The engine half stopped at 12 of its 21 runs on waiting-queue. Detection was then 1 of 4, and ledger was never run. The gate counts as a miss. The plan's one fix round is built, and the owner decided that set B replaces set A for its gate. **Set B is unopened, and its plan is paused.**

**What the numbers do not show.** The practice code is one small class that fits in one request. Larger code may give another answer. The engine and the read were not measured alike: the engine had one run where the read had three. All judges were Claude models. On the four changes meant to be harmless in the harder test, all 12 reads reported a break, but at least one of those changes really had one, so no rate of false alarms follows. On set A the read by Terra had 0 or 3 false findings in 9 healthy or sound runs, and 0 or 1 to 9 untrue claims. Which it is depends on how the near misses in the answer keys are read.

### What is left

#### A. Now, whatever the owner decides later

1. The start check, the ten runs, the marking and the result: see [Next step](#next-step).
2. The owner's decision: does the engine work stop?
3. The Notion pages. The Design page and the Evaluation protocol page were last updated at the close of Phase 1. They do not have Phase 2A's results. Update them after the decision, and have a second agent check them.

#### B. If the owner stops the engine

The plan lets the owner continue, narrow or stop after the fix round of a gate. It says what follows only for a "no-go" after the replay: the orchestrating agent writes up why, with a recommendation to narrow or stop. So these steps are a proposal, for the owner to change:

1. Write the closing record in the brief: what was tried, what was found, and why it stops.
2. Mark the plan as ended, and say so in `README.md`, which now says that v2 is being built.
3. Decide what stays. The plain read exists as `hypertrial-one-shot`. Turning it into something a person uses is not in any plan, and needs a specification of its own.
4. Decide what happens to set B, the stored runs, the VM and the old worktrees. Nothing is deleted without the owner.

#### C. If the owner goes on

By the plan, nothing in 2B or later starts until new checks for changed code pass their gate. Only the owner can decide otherwise, after the fix round. The limits and dates are those of the plan. **None of the money is approved for Codex.**

| Phase | Left to do | Limit | Latest |
| --- | --- | --- | --- |
| 2A | The gate on set B, or a decision by the owner to change the gate | What is left of $60 is $20.48, and none of it is released | Mar 2027 |
| 2B | All of it | $25 | May 2027 |
| 3 | All of it | $50 | Aug 2027 |
| 4 | All of it | $125 | Dec 2027 |
| Reserve | For fix rounds. Using it needs the owner's yes at that time | $20 | |
| 5 and 6 | All of it, only after a "go" | Not set | |

Unspent money rolls forward, by the plan.

**Phase 2A.**

- Settle with the owner, and freeze before any run on set B: whether a run with a lost pair counts as finished; whether `step_changed` can detect a defect, and that it is a false finding on a healthy change; that `unchecked` counts as neither; how questions count on a healthy change; what the Gaps bar asks, since `revise` cannot meet it; how listed near misses are read; and the price.
- The gate as planned may not fit in the money. One full ledger base was estimated at $26 to $35 on Opus. On Terra the rules of the engine half held $15 for one, also an estimate. No full ledger base has ever been built.
- Known weakness: when one operation breaks, the engine still blames claims about others that hold. That was 11 of the 25 findings on the five practice defects, after the fix. O108 stops only part of it, and [the brief](v2-phase-2.md) names the cases that it lets through.
- Checks kept from a review of a *folder* cannot be used by a later review. Checks kept from a review of a *commit* can be, by the code. The ten runs are the first to show it.

**Phase 2B.** The work items are the C, D, M, O, E, X and U rows in [the brief](v2-phase-2.md#work-items):

- records for decisions, findings, triage, confirmation, review, feedback, settings and measures;
- an approval digest that survives a new revision, before any approval code;
- the rules for approval, weakening, blocking, triage, switch-off and the weekly budget;
- the loops for rulings, amendments, triage and confirmation;
- `hypertrial serve` and the review page in `ui/`, which does not exist yet;
- two sealed sets by a blind author (weakenings, and 20 triage failures), then Gate 2B, with one review session by the owner. Its bar "the Set A rerun shows no detection loss" costs money and uses a sealed set.

**Phase 3.** The feasibility trial first, with no model spend: build time (a warm check in at most 2 minutes), memory, and how many of 20 real fixes a check could express (at least 70%). Then Go in `contracts`, `repository`, `runner`, `adapters`, `orchestration` and `cli`, rename matching, and Gate 3 on `scheduler` and `table-store`, with a sealed set and a reserve set. An unscored Iceberg-Go trial then sets the size of the replay. Streaming, listed there, is already done.

**Phase 4.** `docs/v2-phase-4.md` is written and frozen first: the window after the model's training cutoff, 20 to 30 pull requests chosen by a written rule, inputs, models, budgets and judges. Then the build, the replay, the baselines, the blind judging and the report. The owner makes the go or no-go decision. **The window depends on the engine's model.** The plan names `claude-opus-5-5`; the engine's last runs used `gpt-6.1-terra`, whose cutoff is not recorded in this repository.

**Phases 5 and 6, after a "go".** The schema freeze and the six-screen app; then Lean proofs, the shared model, refinement edges and the trusted base; then the owner's release approval for 2.0.0.

**Moved past 2.0.0:** the second-model challenge, mutant scoring, model-upgrade replay and the gap cohort. Their rules are kept under [Deferred](v2-phase-2.md#deferred). The full list of what v2 does not cover is in Part 3 under "Not in this plan".

### Open faults and follow-ups

Every follow-up that the Claude sessions had written down for the engine was checked against the code at `f42841f5` on 2026-12-26, by reading only. What is fixed is left out. Paths are under `engine/crates/`. None of these stops the ten runs. The limit of O108 can put untrue findings in their reports, and the marking rule covers that. The first table matters if the engine goes on, and before 2B.

| Fault or gap | Consequence | Where |
| --- | --- | --- |
| A failed sign-in, a lost connection, a budget stop or a Claude model with no price ends the new-checks step of `revise`, commits the revision and exits 0 | The new checks can never be run again for that revision in that store | `cli/src/commands.rs`, `orchestration/src/revise/extend/mod.rs` |
| Checks kept by `revise --change-dir` cannot be the base of a later revise. `--change-commit` avoids it | Paid checks cannot be reused | `orchestration/src/revise/mod.rs` |
| A stop while claims are being filled in keeps nothing of that part, also not the claims already judged | Paid work is lost | `orchestration/src/revise/extend/fill.rs` |
| A resume or a later command may give a larger `--max-dollars`. This is documented, but the first cap is not recorded and nothing compares the two | The limit can be raised by mistake. Earlier spend still counts | `orchestration/src/build/mod.rs`, `cli/src/commands.rs` |
| Source text is not escaped: a target file with the line `--- source path: x ---` can look like another file to the model. The one-shot reader refuses such files | A wrong claim or check is possible | `model/src/request.rs` |
| A finished stage is restored by its name only, not its prompt version | A resume after a prompt change mixes two versions in one run. Refuse or ask again: not decided | `orchestration/src/build/mod.rs` |
| A claim can still be blamed for a set-up call that breaks after the claim's subject was entered. Documented limit of O108 | Untrue findings | `decision/src/blocked.rs` |
| `downgraded` in a `revise` report gives no reason | A claim can lapse without the reader learning why | `orchestration/src/revise/report.rs` |

**Smaller, in the engine:**

- *Reports.* A `behavior_changed` finding does not name the step that failed. A dropped new check is listed without its trace, so a drop is hard to audit. `revise` does not report `missing_sources`; only `check` does. The raw text of a refused reply is not kept, only its request id, digest and length. Notices about swept temporary files never reach the user.
- *Checks.* A repair's second answer can replace a valid check that was already accepted. `check_rules` stops at the first refused trace, so a fault in a second one uses up the only repair. Stored checks are not validated again by `revise` or by a resumed stage. The harness cuts long exception messages, but not long exception names.
- *Cost.* Sources Disagree asks for each pair of claims and has no limit but `--max-dollars` (25 claims: 300 pairs, up to 900 calls). The first `claims-stated` request is not sized, which cost about $2.2 in cut-off answers on ledger.
- *Stops.* A build in which no claim survives ends with an unclear error and no list of refusals. A reply that is still malformed after its repair stops a build, which can be resumed.
- *Limits of the parser.* Python syntax newer than `rustpython-parser` 0.4.0 makes a file a parse fault. So does a parser thread that cannot start, which has never been seen.
- *Rare.* Run folders are synced to disk only when they are created. Run lines from before the OpenAI provider are compared on provider and model, not on effort. A second `revise` without the new-checks step, after a `check` of the changed revision, is answered as already applied from the newest stored results. If that `check` passed, the earlier findings are not shown.
- *Not recorded as confirmed by the owner:* O77, the prompt wording of O78, and parts of O79.

**Tests that are missing or weak:** exit 3 together with a repair notice; the bare replay stop line; Claude's 1,200 s retry deadline; a slow container kill in the fake Docker; both replies malformed in `repair_malformed`; half a character at the end of a streamed read that did not fail; the reservation figure that `model/README.md` quotes. The schema copy `CHECKS_SCHEMA` in `model/src/schema.rs` has drifted from the real one. Credential tests leave files in the temporary folder. `a_timeout_kills_the_container_and_removes_it` failed once under load, before the runner tests were made serial.

**Not seen live yet, by the records:** a failed sign-in during `revise`, a cut-off pair handled by O106, and a question from Sources Disagree in a `revise` report (O107).

**Text that is out of date or unclear:**

- `v2-orchestration.md`: section 3a names `model_cost` where the output has `cost_usd`, and says "is required" about an attribute that the requests only allow. Section 4 still shows the Phase 1 bars for Gaps and Recheck cost. Section 7 promises "the command to resume", and only flags are printed. The O78 row still says that a class subject cannot give a counting control. The line on S8 leaves out the limit on stub runs.
- `cli/README.md`: when `stopped` appears, the credentials named for a refused replay, and the exit code for a base with no head.
- `orchestration/README.md`: "never calls" a property, and the newer rule for syncing folders.
- Prompts: the checks instruction says that the file follows the records, but it is sent first. The reviewer prompt does not say that a kept list or map is live. Changing a prompt changes its version, and what was measured with it.
- Comments that name old line numbers of `harness.py`.

**In the evaluator, not checked again for this handoff:** the scorer does not read `diffEmpty`, the mark of a run whose change was never applied. This is a second line of defence: since the 36 void reads, the evaluator refuses such a case when its run starts. A bad patch is found only when its own run starts, after earlier runs may have been paid for. And `htev self-test` has no route inside the VM, though target code may not run on the host. The last one needs a rule before 2B.

### Decisions

#### How the plan changed

| Date | Change |
| --- | --- |
| 2026-12-18 | Original plan approved (Part 2) |
| 2026-12-22 | Replanned after Phase 1's first results (Part 3): the replay moves ahead of proofs and the app, Phase 2 splits into 2A and 2B, $300 to the end of the replay |
| 2026-12-23 | Wider checks and the design of the new step approved; the plain read runs on two Claude models |
| 2026-12-24 | The comparison half of Gate 2A runs first. OpenAI becomes a provider, and the engine half moves to `gpt-6.1-terra` at `xhigh`. No paid Claude API call without asking |
| 2026-12-25 | The engine half stops at 12 of 21. Three fixes are built. Set B replaces set A for the next gate |
| 2026-12-26 | The harder test: the engine is not developed further as a finder of defects. Document changes merge after one review. The work stops at a checkpoint and moves to Codex. Claude marks the last test |

#### Waiting for the owner

- When Codex takes over, and whether it may merge reviewed work itself.
- The result of the last small test, and then whether the engine work stops.
- Whether set B is ever run, and whether Codex may open it. The open questions on it are listed above.
- Whether a claim that was approved only by delegation can block. The orchestrator recommended no.
- The rows marked "For the owner" in [the orchestration design](v2-orchestration.md#open-decisions) that are still open. O72 touches money.
- Two points about the Keychain, which are in the private handover.

### Rules that are easy to get wrong

Part 3 holds the full rules on merging, spend and what waits for the owner. **Two of them do not hold for Codex until the owner says so:** that spend within an approved phase limit needs no further approval, and that the orchestrating agent merges accepted pull requests itself. So: no paid call without a new yes, even though the $60 of Phase 2A is not used up, and no merge. Phase tags, Notion updates and delegated approvals were also given to the Claude orchestrator. Ask before the first of each.

- **What Codex may do is for the owner to confirm:** merging reviewed work, any paid call, and opening any sealed file. What an agent opens is sent to its provider. The owner allowed files of waiting-queue and ledger to be sent to OpenAI. That was not asked for set B.
- **What only the owner changes:** v1 (`src/hypertrial`, `duke/` and their tests), CI files, `tests/test_lean_ci.py`, `AGENTS.md` and `PROJECT_AGENT.md`.
- **Checks by risk.** Documents and practice results get one independent review and one round of fixes. Engine code, sealed cases, spending and gate results get a full review and a separate verification.
- **Cheap tests first.** Before a build of more than two hours, write down the result that would drop it, and run the cheapest test that could give it. If a fix still needs special cases after two reviews, simplify.
- **One approval per stage, and one-page results.**
- **Separate roles.** The agent that wrote a change never reviews or verifies it. Reviewers and verifiers never fix code. Verify only after a clean review, on the exact tip with `main` merged in.
- **One writer per file.** Each writer has its own worktree, scratch directory and `CARGO_TARGET_DIR`.
- **Stay blind.** Whoever will run or judge a gate does not open its sealed cases, its answer keys, or results by case. The closed files are listed in the private handover.
- **Runner.** Docker runs only in the Colima VM `hypertrial-runner` (context `colima-hypertrial-runner`), one agent at a time. Do not stop or reconfigure it, and do not remove containers, volumes or images an agent did not create. Building pinned images in it is allowed since 2026-12-22. Target code never runs on the host.
- **Read-only inputs.** `../waiting-queue` is never modified. Engine implementers do not read `../hypertrial-targets-eval`, which holds sealed cases.
- **Credentials.** Agents never read keys, tokens or credential files, and never answer or cause a Keychain question. Live OpenAI runs use `--credentials keychain`, read by the engine itself. The engine file of the paid runs is not copied, rebuilt or signed again for a live run, because the Keychain permission may hang on that file.
- **A refused permission is not worked around.** Stop and ask the owner.
- **Never in a public place:** what a sealed case holds, or which case is of which kind. This repository is public.

### Money

| | Spent | Note |
| --- | --- | --- |
| Phase 1 | About $25.35 to $25.62 of its own $60 | Two earlier smoke builds had their own $5 cap |
| Phase 2A, Claude API | $18.157914 | About $18 of credit was left by the owner's count on 2026-12-24. No paid Claude API call has been made since |
| Phase 2A, OpenAI | $21.361133 | Of the owner's $100 of credit |
| Phase 2A together | $39.519047 of $60 | |

- **No approval for further spend is open.** The approval for the last test covered one paid review of at most $1.50, and it is used.
- `--max-dollars` caps the total ever spent in a target's transfer log, not one run. A run on a copy of an old base must add what that log already holds.
- The evaluator charges a discarded build its full budget.

### Gates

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

### Running the evaluator

- `htev` finds the target beside its own checkout, as `../waiting-queue`. A checkout made elsewhere needs that path.
- A build that is killed, for example by closing the laptop, writes no base record. `--engine-resume` then refuses it, and `--engine-discard` is the only route. A build that stops by itself can be resumed.
- Live runs need the laptop open. Reviews on Terra took about 27 to 38 minutes each, and runs of stored checks about 4 minutes each.
- `htev eval run` exits 0 when a run is recorded as an error. Read the run's status, not the exit code.
- `revise` runs no search. With a model it judges Sources Disagree only as part of its step for new checks, and only when a document or a test changed. Without a model it does not.

### Not checked

Carried over from the first session's handoff of 2026-12-20, and not looked at again for this one unless a line says so:

- Real `SIGKILL` and torn writes. Crash tests kill in-process, and the revise path's crash states were not probed. Phase 2A changes that path. The rerun's one real kill, in the middle of a build, was discarded and not resumed, so it tested nothing here.
- The code added in the last two fix rounds of #267 was verified but not read again by a code reviewer.
- Against the release binary: `--change-dir` overlaps, an unknown `--resume` on existing state, fake-key echo, the absence of a Keychain call, and exits 4 and 5 from `build`, `check` and `revise`. The crate's library-level tests cover these.
- `make verify` and `scripts/verify-docker` have not been run since Phase 0, and the v1 suites were not re-run on engine branches.
- The end-to-end test's defect step takes its failure from the scripted runner, not from the edit. It tests the plumbing, not detection.

New for this handoff: nothing has been tried from inside Codex, and `ten.sh` has never run.

### Known limits

- **Trust boundary of the store.** A completed stage's log is restored on resume without re-derivation, and a consistent rewrite of a head and its report passes `verify`. The defence is file permissions on the state directory.
- **Stub verdicts.** A hostile target that forges the reporter's output quietly can produce a false stub verdict.
- **Symbolic links in a target** are a typed error.
- **A first log write that fails** is reported as a failed call, although nothing was sent.
- **Recorded spend is not confirmed against the published prices.** The Phase 1 brief says why cache reads are probably overstated.
- **Refactoring is untested.** No cohort case renames or moves code.
- **OpenAI lists no dated version of `gpt-6.1-terra`,** so the model can change under the same name.

### Where to read more

| Document | Holds |
| --- | --- |
| [`v2-plan.md`](v2-plan.md) | The plan in force. Part 3 is a copy of it. Changes go into that file, not into the copy |
| [`v2-phase-2.md`](v2-phase-2.md) | The Phase 2 brief: design, gates, every result of 2A, the 2B scope and what is deferred |
| [`v2-phase-2-evidence.md`](v2-phase-2-evidence.md) | How the practice tests were made and marked, with digests |
| [`v2-prototype.md`](v2-prototype.md) | Phase 1: scope, bars and results |
| [`v2-orchestration.md`](v2-orchestration.md) | The engine's design, and every decision from O1 to O108 |
| [`v2-openai-provider.md`](v2-openai-provider.md), [`v2-one-shot-reader.md`](v2-one-shot-reader.md) | The OpenAI provider and the plain read |
| [`v2-notes-go.md`](v2-notes-go.md), [`v2-notes-lean.md`](v2-notes-lean.md) | Investigations for Go and Lean. They use the old phase numbers |
| Notion, "v2 — A Living, Checked Specification" | The product design, V2-001 to V2-028 |

### Housekeeping

- Agent worktrees are under `.claude/worktrees/`. Look inside one before removing it, and never run `git worktree prune`. `v2-2a-fix-blocked` holds one unfinished, unused edit; ask the owner before removing it.
- The main checkout stays on `main` and is behind `origin/main`. Work in a new worktree from `origin/main`.
- The files of the paid runs and the evaluator's folders are outside this repository, and the scripts of the last test use fixed places there. Do not move them.
- The Claude sessions are kept until the last test is finished. Their transcripts are not given to Codex, because they hold sealed answers.

## Part 2: the original plan of 2026-12-18, in full

Copied from `docs/v2-plan.md` at commit `f95cf440` ([#244](https://github.com/hypertrial/hypertrial/pull/244)). Only the heading levels are changed. **It is history:** Part 3 replaced it on 2026-12-22, with other phase numbers. "You" in it is the owner.

### Hypertrial v2: end-to-end implementation plan

#### Context

Approved by the owner on 2026-12-18. v2 is approved as a design (Notion: "v2 — A Living, Checked Specification", V2-001 to V2-028) and has a merged step-1 brief (`docs/v2-prototype.md`, #243). Nothing is built: the repo holds only the v1 Python engine and Duke. This plan takes v2 from an empty `engine/` to a replayed-history evaluation on Iceberg-Go, which decides whether 2.0.0 is cut.

Decisions the owner made on 2026-12-18, which the plan follows. "You" below is the owner:

| Topic | Decision |
| --- | --- |
| Plan ends at | Iceberg-Go replay and a go/no-go on 2.0.0 |
| Who builds | Claude agents under your orchestration policy. You approve specs and merges |
| Prototype code | Evolves into the engine. Records are unstable until a schema-freeze milestone |
| v1 | Frozen completely now: no changes to `src/hypertrial`, `duke/` or their tests. Baseline is tag `v1.1.0` |
| Workspace | Ten crates from day one under `engine/`: `contracts`, `repository`, `adapters`, `runner`, `evidence`, `decision`, `orchestration`, `cli`, `publication`, `model` |
| Checks | Structured traces run by a reviewed, pinned harness. No model-written code executes |
| Runner | Docker via Colima, as v1 |
| Encoding | RFC 8785 canonical JSON |
| Human surface | A new local web app (the six screens), reusing Duke components. `duke/` stays frozen |
| Backends before replay | Tests and traces, plus Lean as the one proof backend |
| Challenger (V2-006) | OpenAI GPT as the second provider |
| Roles A–E | You fill all five. Agents propose the model and harness, you accept |
| Ruling | An answer at C approves the claim as a person's ruling. It cannot block until an executable check passes |
| Adjudication | One blind adjudicator for the prototype. Two blind reviewers plus a third for the replay |
| Gap cohort (V2-028) | Six targets that already exist in the org. The Evaluation Protocol is amended |
| Replay history | One Iceberg-Go subsystem's merged PRs over a fixed window, frozen before any run |
| Budget | A dollar cap per phase, set by you before the phase starts |
| Stale Notion pages | All brought in line before engine work |
| Plan and versions | This plan is committed as `docs/v2-plan.md`. Each phase ends in a tag `2.0.0-alpha.N` |

#### How every change is made

- **Spec first.** Each phase starts with a brief `docs/v2-phase-N.md` (scope by requirement ID, record changes, pass bars, exit criterion), reviewed and merged before code. Phase 1's brief is `docs/v2-prototype.md`
- **Pipeline per change.** `implementer` writes, `test-engineer` adds tests, `code-reviewer` reviews, `verifier` runs the gates. Findings go back to the implementer. No agent reviews its own work, and two agents never write the same files at once
- **One PR per coherent change**, through the required CI check, squash-merged by you or on your word
- **Gates.** `make check` and `make ci` extended to cover `engine/` and the UI. Docker-dependent tests run through a v2 equivalent of `scripts/verify-docker`, and a change that needs the runner is incomplete without it
- **Spend.** No comparison run starts without that phase's cap and its frozen revision, models and prices recorded in the brief

#### Phase 0: alignment and setup

No engine behaviour. Ends when an empty workspace builds and tests in hosted CI.

1. **Confirm the Notion page points at the merged brief** (#243), not at a draft
2. **Commit this plan** as `docs/v2-plan.md`
3. **Amend `docs/v2-prototype.md`** for decisions that changed since it merged: RFC 8785 in place of v1 canonical bytes, the ten-crate layout, `check.body` as a structured trace run by a pinned harness, "evolves, records unstable" in place of "throwaway", Docker runner
4. **Repo pointers.** `AGENTS.md` and `README.md` name `docs/v2-plan.md` and the phase briefs as the specification for `engine/` and the UI, and state the v1 freeze. `CONTRIBUTING.md` gets the v2 Docker rule
5. **Notion, by subagents with targeted edits and an independent check after each page:**
   - Main page: resolve the Ruling open question as decided; replace the Paper Review's three evidence labels note if it conflicts with the five dimensions; amend V2-028 to the six existing targets
   - Rust Architecture & Migration: rewrite the body against V2-001 to V2-028 (drop CAS/FAS, receipts, binding PASS), add owners for V2-025 to V2-028, name Docker via Colima, state that checks are structured traces
   - Evaluation Protocol: remove the v2.0 release gates and "Rust readiness" list, define the step-1 cohort, set the use measures now "Not yet set", fix the G2/G3 efficiency wording, state adjudication per phase, redefine the gap cohort
   - Worked Verification Examples and TinyProofs: rewrite to the current design or mark each section superseded, with TinyProofs stated as out of scope until after the replay
   - Main diagram: change loop 5's label and "Only B approves" to match the Ruling decision, and `queue.py` to `waiting_queue.py` (you edit the `.drawio`, or an agent edits the XML and you re-export)
6. **Toolchain.** Install Rust with `rustup` (not installed today). Add `engine/rust-toolchain.toml`, `engine/Cargo.toml` (workspace, `unsafe_code = "forbid"`, pinned lockfile) and ten crates that compile empty
7. **Make and CI.** Map `build`, `format`, `format-check`, `lint`, `typecheck`, `test` to `cargo` for `engine/` alongside the v1 commands, record the mapping in `README.md` per Hypertrial Make v0.1.0, and add a required hosted job running `cargo fmt --check`, `cargo clippy -D warnings` and `cargo test`. Hosted CI today runs no test suite
8. **Evaluation harness, in `hypertrial-targets-eval`:** extend the "plain" condition (`src/htev/evalrun.py`) to take revision 1 plus a change; add the tool-using-agent condition (G3) at a matched budget; add a driver for the `hypertrial` binary that emits the result shape `scoring/hypertrial_driver.py` produces
9. **Mount or clone waiting-queue** at a path passed by argument, not the fixed `/Volumes/Mac SSD/...` path

#### Phase 1: prototype on waiting-queue → `2.0.0-alpha.1`

Scope, records and pass bars are in `docs/v2-prototype.md`. Work by crate, porting the idea from v1 where one exists (v1 files are read, never changed):

| Crate | Builds | v1 reference |
| --- | --- | --- |
| `contracts` | Record types, schema validation, RFC 8785 bytes and digests, sentence generation and regeneration check (V2-001, V2-002, V2-020) | `src/hypertrial/audit/records.py`, `canonical.py` |
| `repository` | Pinned checkout, source reading, symbol resolution for `subject`, applying a change to revision 1 | `gitio.py`, `audit/inventory.py` |
| `adapters` | Python trace harness: pinned, reviewed, runs a structured trace and reports observations, with failing control and witness (V2-010) | `audit/trace_harness.py` |
| `runner` | Docker via Colima, read-only target, resource limits | `worker_docker.py`, `colima.py`, `image_templates.py` |
| `model` | Provider interface, Claude provider, Keychain credentials, pricing and cost, transfer log (V2-023) | `agent_claude.py`, `keychain.py`, `pricing.py`, `cost.py` |
| `orchestration` | Build loop: propose claims, derive obligations with fidelity check, search for useless implementations (V2-007). Check loop: run traces, record results. Revision loop: carry-over, orphans, Behavior Changed | `audit/scl.py`, `audit/ivl.py`, `audit/execute.py`, `audit/mutate.py` |
| `evidence` | Results with the five dimensions, gap listing (V2-012) | `audit/store.py` |
| `decision` | Pure functions: Observed → Corroborated (V2-003), no self-judging (V2-004), finding kinds, carry-over rule | `decisions.py` |
| `cli` | `hypertrial` binary: machine JSON on stdout, diagnostics on stderr | `cli.py` |
| `publication` | Empty | |

Before the comparison run: confirm a degenerate implementation can survive the empty-requirement case (the Gaps bar's precondition), freeze the engine commit, models, prices and cap in the brief.

**Exit:** every pass bar has a recorded result against a named commit, and the three questions (identity, recheck cost, gaps) have written answers. You decide whether to continue. A failed bar with a clear reason still ends the phase.

#### Phase 2: the full claim lifecycle → `2.0.0-alpha.2`

- **Approval and weakening.** Approved status, role B decisions, stated versus inferred rule (V2-002), semantic-dependency tracking and the preservation check (V2-005)
- **Ruling and amendment loops.** C's answer approves as a ruling; claim problems found while checking return to the build loop
- **Findings.** Sources Disagree (including document against document), Behavior Changed, Breaks an Approved Claim, and the blocking rule (V2-016)
- **Triage and confirmation.** Classify harness, mapping, model or code (V2-013); minimize, rerun fresh, rank, two reviews with the first blind, suggested fix (V2-014)
- **Challenge.** OpenAI provider behind the `model` interface, with a planted-bad-claim set and its catch rate (V2-006)
- **Distinguishing power.** Mutants including past bug fixes, equivalent-mutant removal, margin over trivial claims, implied-claim dropping (V2-008)
- **Operations.** Fast and deep tiers and the spend router (V2-019), attention budget (V2-022), Fix and Not useful feedback with the 10% switch-off (V2-018), per-step model upgrade replay (V2-021), measures (V2-024), role A settings for budget and what may be sent (V2-023)
- **Schema freeze.** At the end of this phase the record schema gets a version, and later changes need a migration

#### Phase 3: proofs and the trust graph → `2.0.0-alpha.3`

- One checker interface with test, trace and Lean backends (V2-027). Adding Lean must change no claim identity, approval or record schema, checked by a test
- Shared executable model for waiting-queue, owned by E, loaded by both proof and trace validator (V2-011). Agents propose it, you accept
- Deterministic hygiene gate before every proof (V2-009), with trusted-base axioms allowed
- Refute before prove, with witnesses (V2-010); cost-based proof selection for high-risk claims
- Refinement edges from intent to deployment with their own evidence (V2-025) and trusted-base nodes with staleness on change (V2-026)
- v1 reference: `proof_lean.py`, `proof_checker.py`

#### Phase 4: the web app → `2.0.0-alpha.4`

- A new app in `ui/`, served by `hypertrial` over local HTTP, reading and writing through the engine only
- Six screens from the wireframes: pull request review, B's decision inbox, claim page with chain strip, trusted base, owner settings, ledger
- Lift components, Vitest and Playwright setup from `duke/` by copying. `duke/` is not edited
- `make verify` gains the new Playwright suite on recorded engine responses
- Starts after Phase 2's schema freeze. It can run alongside Phase 3, since the two touch different directories

#### Phase 5: Go and the gap cohort → `2.0.0-alpha.5`

- Go trace harness in `adapters`, pinned and reviewed, proven first on the org's Go targets (`table-store`, `scheduler`)
- **Specification Gap cohort** on six existing Python and Go targets. Proposed: `waiting-queue`, `ledger`, `warehouse`, `scheduler`, `table-store`, `access`. You confirm the six. Seeded gaps and complete-specification controls are written by an agent with no access to the engine or this plan, then preregistered in `hypertrial-targets-eval`
- Run G2, G3 and G4 at a matched budget. Report gap recall, false positives, review time and cost per confirmed gap

#### Phase 6: Iceberg-Go replay → `2.0.0-alpha.6`, then the 2.0.0 decision

1. Choose one subsystem and a window of merged PRs, with bug-fix PRs as ground truth. Freeze the list, engine commit, models, prices and cap in `docs/v2-phase-6.md` before any run
2. Build the executable model and harness for that subsystem. Agents propose, you accept as E. This is the largest unknown in the plan: CCF's trace mapping took about two engineer-months
3. Build the network at the window's first revision. You approve claims as B through the web app, with time recorded
4. Replay each PR through the fast tier, with deep sweeps at fixed points. You answer findings as C
5. Run G1 (current practice), G2 (one-time read) and G3 (tool-using agent) on the same PRs at a matched budget
6. Adjudicate with two blind reviewers and a third. **The reviewers must be named before this phase starts**, since you fill every other role
7. Report use measures, action rate per finding category with silence counted as ignored, missed bugs, cost, and 95% intervals. The result, pass or fail, decides whether 2.0.0 is cut

#### Not in this plan

TinyProofs and upstream reports (role D's outlets), CI gating on live repositories, a GitHub integration that posts findings on real pull requests, SMT, TLA+, Verus and Kani backends, binary signing and distribution, and auditing #240 and #241 on v1.

#### Risks

- **Model and harness cost for Iceberg-Go** may exceed what one person can own. The Phase 6 brief sets a size limit on the subsystem, and Phase 5's Go targets test the harness cheaply first
- **Traces cannot express everything** (v1's known limit: tuples, identity, concurrency). Gaps this causes are reported as coverage gaps, not hidden. Sandboxed model-written tests stay a later option behind the checker interface
- **One person in five roles** makes review-time and use measures a single-subject result. The report says so
- **Identity may not survive refactoring.** The prototype cohort tests it weakly, so Phase 6's real PRs are the first real test
- **The v1 freeze leaves #240 and #241 unaudited on `main`.** The baseline is the tag, so this does not affect comparisons

#### Verification

- **Each change:** `make check` (ruff, pyright and pytest for v1, unchanged; `cargo fmt --check`, `clippy`, `cargo test` for `engine/`; `tsc` and Vitest for `ui/`), then `make ci`. Docker-dependent tests with the runner up
- **Each phase:** every pass bar in its brief has a recorded result against the tagged commit, checked by the `verifier` agent, which does not write code
- **Records:** schema validation and exact sentence regeneration on a fixture network; a test that a check without a failing control and witness is refused; a property test that `decision` is deterministic
- **End to end, Phase 1:** `hypertrial` builds the network on waiting-queue `246b8b2`, applies each third-blind-set change, and the results are scored through `hypertrial-targets-eval` by a blind adjudicator
- **End to end, Phase 6:** the replay report, reproduced from the frozen PR list and engine tag
- **Notion:** each edited page is refetched and checked by a second agent against this plan and the repo

## Part 3: the plan in force, of 2026-12-22, in full

Copied from [`docs/v2-plan.md`](v2-plan.md) at commit `f42841f5`. Only the heading levels are changed. The file itself is what counts: later changes go there. Part 1 says which of its rules do not hold for Codex yet, and what has happened since.

### Hypertrial v2: end-to-end implementation plan

#### Context

Approved by the owner on 2026-12-18. Replanned and approved by the owner on 2026-12-22. The 2026-12-22 order tests the main risk first, on real history, and builds the rest only if that test says "go". Where a 2026-12-22 decision replaces a 2026-12-18 decision, the table below says so.

The design is the Notion page "v2 — A Living, Checked Specification" (V2-001 to V2-028). The Phase 1 scope is [`docs/v2-prototype.md`](v2-prototype.md). Nothing in v2 is released. The repository holds the v1 Python engine, Duke, and the Rust engine under `engine/crates/`.

Phase 1's first comparison run reported nothing on five of six seeded defects in changed code. A one-shot read by the same model found all six in the v1.1.0 evaluation, at about $0.01 a run ([release notes](release-1.1.0.md)). The Phase 1 rerun of 2026-12-22 detected one of the six. Its results are in [`docs/v2-prototype.md`](v2-prototype.md#rerun-results-against-cd885e6-2026-12-22), not here.

#### Decisions

##### Decided 2026-12-22

| Topic | Decision | Replaces (2026-12-18) |
| --- | --- | --- |
| Priority and order | Earliest real evidence. The Iceberg-Go replay comes before the proofs and the web app | Replay as the last phase, after the lifecycle, Go, proofs and the app |
| Phases | 1 close-out, 2A detection, 2B slim lifecycle, 3 Go, 4 replay, 5 schema freeze and web app, 6 Lean and trust graph, then 2.0.0. See the phase map | Phase numbers |
| Detection | Phase 1 closes with the rerun's result. New checks for changed code come first in Phase 2A, and nothing else starts until they pass | |
| Gates | Every phase ends with a baseline comparison. Before the replay, a miss on Detection or False findings gets one fix round on fresh cases, then the owner decides. Gaps and Recheck cost are recorded pass or fail and trigger no fix round before the replay | |
| Lifecycle before the replay | Approval, blocking on broken approved claims, rulings on findings, triage and confirmation, fast and deep tiers | |
| Not needed for 2.0.0 | Second-model challenge (V2-006), mutant scoring (V2-008), model-upgrade replay (V2-021), gap cohort (V2-028). They move past 2.0.0 | Challenger (V2-006), gap cohort (V2-028) |
| Owner time | Under 2 hours a week, through a small local review page | Human surface (the six-screen app moves to Phase 5) |
| Agent delegation | Agents may review model and harness changes, pre-sort claims, make delegated approvals of claims quoted directly from documentation, and draft rulings. Delegated approvals are listed for the owner to undo. Drafted rulings are not decisions. See [Delegated work](#delegated-work) | Roles A to E: the owner fills all five |
| Money | $300 of model spend from 2026-12-22 to the end of the replay, approved phase by phase. Spend within an approved phase limit needs no further approval. Using the $20 reserve needs the owner's yes at that time | Budget per phase, set by the owner |
| Baselines | The one-shot read and the tool-using agent run from the first gate, Gate 2A. The owner installs and signs in to the `claude` CLI before then | Tool-using agent moved to the 2026-12-18 Phase 5 on 2026-12-21 |
| Replay | Iceberg-Go `types.go`, `literals.go`, `transforms.go`, `partitions.go` and `schema.go`. 20 to 30 merged pull requests. Two blind agents judge; the owner settles splits | Two blind reviewers plus a third |
| What "go" means | At the same budget, Hypertrial catches bugs that both baselines miss, with no more false findings and no higher cost per confirmed bug. The full rule is in [Phase 4](#phase-4-iceberg-go-replay) | |
| Test code | Data-only traces. A sandboxed test design comes to the owner only if traces fall short | |
| Go parser and hosted CI | tree-sitter for Go. No hosted engine check. CI files stay with the owner | |
| Phase 2 brief | All nine recommendations accepted, with one dated revision allowed after the first live run | |
| Schema freeze | After the replay (Phase 5), not at the end of Phase 2 | Freeze at the end of the 2026-12-18 Phase 2 |
| Merging and standing steps | Without asking, the orchestrating agent merges accepted pull requests in `engine/`, `ui/`, `docs/` and `hypertrial-targets-eval`, pushes phase tags after the owner's gate decision, builds pinned container images and updates Notion pages. See [Merging](#merging) | Merging |
| Sessions and deadline | One new session per phase, Opus 5.6 at high effort (the owner's instruction later on 2026-12-22; it was Opus 5.5 at medium effort, as asked on 2026-12-19). This is about the Claude Code sessions only: the model the engine calls stays `claude-opus-5-5` unless the owner changes it. An Iceberg-Go result by the end of December 2027 | |

##### Still in force from 2026-12-18

| Topic | Decision |
| --- | --- |
| v1 | Frozen completely: no changes to `src/hypertrial`, `duke/` or their tests. Baseline is tag `v1.1.0` |
| Workspace | Ten crates under `engine/crates/`: `contracts`, `repository`, `adapters`, `runner`, `evidence`, `decision`, `orchestration`, `cli`, `publication`, `model` |
| Prototype code | Evolves into the engine. Records are unstable until the schema freeze |
| Checks | Structured traces run by a reviewed, pinned harness. No model-written code executes |
| Runner | Docker via Colima, as v1 |
| Encoding | RFC 8785 canonical JSON |
| Backends | Tests and traces until the replay. Lean comes after it (Phase 6) |
| Ruling | An answer at C approves the claim as a person's ruling. It cannot block until an executable check passes |
| Roles A to E | The owner fills them. Agents propose the model and harness, and the owner accepts. The delegations are listed under [Delegated work](#delegated-work) |
| Adjudication | One blind adjudicator, as in Phase 1, for the gates before the replay (the 2026-12-18 text said this for the prototype only; see [the additions](#added-by-the-orchestrating-agent)). The replay uses two blind agents (see the 2026-12-22 table) |
| Replay history | One Iceberg-Go subsystem's merged pull requests over a fixed window, frozen before any run |
| Stale Notion pages | Brought in line before engine work |
| Versions | Each phase ends in a tag `2.0.0-alpha.N`, numbered by the phase map |
| Parallel work | Up to eight agents at once, each writer in its own worktree with its own directories. Review, verification and added tests start together on the same commit, with a final verifier pass on the tip |
| Schema changes | One serialized lane: one small `contracts` pull request at a time, merged first |
| Live tests | One live lane on the runner VM: one agent at a time |
| Design decisions | Made by the build, recorded in the phase brief or design document, and listed for the owner to accept or change |

#### Phase map

The 2026-12-22 order renumbers the phases. Other documents and code comments use the old numbers (the notes files say "Phase 3 Lean" and "Phase 5 Go"), so read them with this map:

| 2026-12-18 | 2026-12-22 | Change |
| --- | --- | --- |
| Phase 0, setup | Phase 0 | None |
| Phase 1, prototype | Phase 1 close-out | Closes with the rerun's result |
| Phase 2, full claim lifecycle | Phases 2A and 2B | Only the parts the replay needs. The rest is deferred in [`docs/v2-phase-2.md`](v2-phase-2.md) |
| Phase 3, proofs and trust graph | Phase 6 | Starts only after a "go" from the replay |
| Phase 4, web app | Phase 5 | The schema freeze comes first. The review page starts in 2B |
| Phase 5, Go and gap cohort | Phase 3 | Gap cohort dropped (V2-028) |
| Phase 6, Iceberg-Go replay | Phase 4 | Same purpose, narrower scope |
| 2.0.0 decision | 2.0.0 | After the Phase 5 and Phase 6 gates, and the owner's release approval |

Tags follow the new numbers: `2.0.0-alpha.1` at Phase 1 close-out, `alpha.2` at 2B, `alpha.3` at Phase 3, `alpha.4` at Phase 4, `alpha.5` at Phase 5, `alpha.6` at Phase 6. Phase 2A has no tag. The repository has no `2.0.0` tag yet.

#### Phases, limits and latest dates

Dollar splits are estimates. Unspent money rolls forward. Dates are latest acceptable, not forecasts. The $300 excludes spend before 2026-12-22, including the roughly $13 already spent against Phase 1's $60 cap. The $20 close-out limit covers all rerun spend since 2026-12-22, including the first base build that was stopped at the owner's request that day at 08:21 UTC.

| Phase | Delivers | Limit | Latest | Tag |
| --- | --- | --- | --- | --- |
| 1 close-out | Rerun scored and recorded | $20 | Jan 2027 | alpha.1 |
| 2A | Detection on changed code | $60 | Mar 2027 | none |
| 2B | Slim lifecycle and review page | $25 | May 2027 | alpha.2 |
| 3 | Go support and Iceberg-Go trial | $50 | Aug 2027 | alpha.3 |
| 4 | Iceberg-Go replay, go or no-go | $125 | Dec 2027 | alpha.4 |
| Reserve | Fix rounds | $20 | | |
| 5 | Schema freeze and full web app | Set after "go" | | alpha.5 |
| 6 | Lean proofs and trust graph, then 2.0.0 | Set after "go" | | alpha.6, 2.0.0 |

The $300 is the sum of the limits for the close-out, 2A, 2B, 3 and 4 ($20, $60, $25, $50 and $125), plus the $20 reserve. The $60 cumulative cap is Phase 1's own cap (`docs/v2-prototype.md`). The rerun must stay under both that cap and the $20 close-out limit. Each later phase uses its own limit from the phase table. The engine's `--max-dollars` caps the cumulative spend in a target's transfer log, so a run's cap is what that log already holds plus the part of the phase limit given to that run. The phase's brief states it. A build in a fresh state folder starts a new log, so in evaluation runs the evaluator's own `--max-dollars` holds the total, and it keeps charging for builds that were set aside.

If work runs late, cut in this order: attention-budget tuning, deep-tier scheduling, pull requests from 30 down to 20. Never cut the baselines, the blind cases or the feasibility trial.

#### Gate rule

- Each gate compares the phase's build with the baselines, and checks each bar in the phase brief against a named commit. Bars are fixed before any run.
- Before the replay, a miss on Detection or False findings gets one fix round on fresh cases. Set B is opened only for a fix round. Each other sealed set is opened once, at the gate that uses it, after its digest is frozen.
- After the fix round, the owner decides: continue, narrow, or stop.
- Gaps and Recheck cost are recorded pass or fail at Gate 2A. Neither triggers a fix round before the replay.
- The tool-using agent is reported beside the others, with no bar.
- A verifier who wrote none of the code records each bar.

#### Added by the orchestrating agent

This document is an edited version of the text the owner approved on 2026-12-22, not a copy. Wording, file references and explanations differ, and rules still in force from the 2026-12-18 plan are carried over. The additions below go further: they set a rule, a condition or a piece of work that neither text has. The list was made by comparing this document with both texts on 2026-12-22. An addition it misses has the same standing: the owner has not approved it, and can change it.

- **Adjudication.** One blind adjudicator for every gate before the replay. The 2026-12-18 text said so for the prototype only, so the "Still in force" row above extends it.
- **Gate rule.** Each sealed set other than set B is opened once, at the gate that uses it, after its digest is frozen.
- **Limits.** The $300 excludes spend before 2026-12-22, and the $20 close-out limit includes the base build that was stopped that day. Spend within an approved phase limit needs no further approval. This is how the agent reads the approved "phase by phase". Using the $20 reserve needs the owner's yes at that time. How the engine's and the evaluator's `--max-dollars` are set against a phase limit.
- **Phase 2A, proposed on 2026-12-22 and approved by the owner on 2026-12-23.** Wider traces, brought forward in part from Phase 3, and the changes to the new step that the diagnosis calls for. They are in [`docs/v2-phase-2.md`](v2-phase-2.md#design).
- **Phase 2A.** The "Rules" block. Under "Fix alongside", how the remaining schema minimums are handled, and recovery from an answer that reaches the output limit. Re-running a tool-using agent run that fails because of the runner VM.
- **Delegated approvals.** The approved decisions table says agents may approve "low-risk claims". This document uses the narrower wording of the approved text's second point: claims quoted directly from documentation. It also limits delegated decisions to `approve`.
- **Gate 2A.** In a fix round, the Gaps bar uses set B's weak requirement.
- **Gate 2B.** The seeded weakenings and triage failures are sealed, and a blind author writes them. The approved text says only "seeded".
- **Phase 3.** The pure-Rust reasoning in `repository/README.md` is updated in the same change as the Go parser.
- **Phase 4.** The count of commits in the replay window is run again before the freeze. The two judges' models and prompts are named before any run.
- **Phase 5.** The browser tests run on recorded responses, and the app reads and writes through the engine only.
- **Status notes.** The close-out section and the last line of this document say what has been done since the approval.
- **Phase 2 brief.** The rules marked **Assumed** in [`docs/v2-phase-2.md`](v2-phase-2.md).

#### Phase 0 and Phase 1 (history)

- **Phase 0, setup.** The plan was committed, and the ten-crate workspace is under `engine/crates/`. The Phase 0 items are listed in the 2026-12-18 version of this plan, in git history; their status is not restated here.
- **Phase 1, prototype on waiting-queue.** The scope and pass bars are in [`docs/v2-prototype.md`](v2-prototype.md). The first comparison run and the rerun are recorded there, with their results and deviations.

#### Phase 1 close-out (done)

The owner closed Phase 1 on 2026-12-22, and the tag `2.0.0-alpha.1` was pushed at `6c9d290` the same day. The steps below are kept as they were approved.

Steps 1 to 4 were done on 2026-12-22. Step 3 was not done as approved: the evaluator refused the resume in step 3, so the orchestrating agent discarded the interrupted build and built it again, without asking first ([deviations](v2-prototype.md#rerun-results-against-cd885e6-2026-12-22)). One base build is an error, and ten of the 33 runs have no result, as the results record.

1. Start the `hypertrial-runner` VM and update the local `main` checkout.
2. Recreate the evaluator worktree at `b479d8e`, and update its path in `phase1-rerun/run.sh`. Check the binary's and the plan's SHA-256 against the pre-registration.
3. Resume the interrupted base build with `--engine-resume`, then run the remaining runs. Record the stop as a deviation.
4. Blind adjudication, `htev eval score`, and the results beside the first run's in `docs/v2-prototype.md`. Flag v13b-02 as not held out.
5. Documentation PR: this plan, `docs/v2-phase-2.md`, and the bar changes in `docs/v2-prototype.md`. `docs/v2-handoff.md` is refreshed in this same PR.
6. Update the Notion design and evaluation pages, checked by a second agent. Tag `2.0.0-alpha.1` after the owner's gate decision. Then start the Phase 2 session.

#### Phase 2A: detect defects in changed code

**Diagnose first, at $0.** For the five silent cases of the first run (v13b-01, 04, 05, 06 and 10), use the stored networks to classify each miss: no claim on the changed code, a claim with no check, or a check that misses the change.

**Design.** `revise` gains a model step after the stored checks run:

1. **Select.** Take the changed symbols from `apply_change` (`repository/src/change.rs`), and the claims whose subject or `reached` code they touch, including obligations listed as gaps.
2. **Fill missing claims.** For a changed symbol with no claim, run the claim stages on the base revision. An inferred claim never judges the code it came from (V2-004).
3. **Write checks** from those claims' obligations, giving the model the diff. Reuse the checks stage, its repair rule and its validators (`build/checks.rs`, `build/call.rs`, `validate/`).
4. **Run on both revisions.** A check counts only if it passes on the base with a failing control and a witness. If it then fails on the change, it is Behavior Changed. If it fails on the base, it is not a finding against the change.
5. **Rerun Sources Disagree** on touched claims when documents or tests changed. Revise runs no Sources Disagree stage today.
6. **Keep** the new checks in the network for later revisions.

**Rules.**

- No new record types. The schema is not frozen, and 2A uses the records as they are, except that the content of `check` gains the wider traces the owner approved on 2026-12-23 ([the Phase 2 brief](v2-phase-2.md#design)).
- A model writes checks as data only. The existing validators accept or refuse them, and no model code runs.
- A new check's counting rule is the one in step 4. The record keeps the facts; the decision code judges them.
- Revise makes no model call today. The new step runs only with the new model and budget flags. `--no-new-checks` keeps today's behaviour.
- A call whose worst case exceeds what is left of the phase limit is refused before it is sent, as the model crate already does.

**Files** (paths under `engine/crates/`):

- `orchestration/src/revise/extend.rs` (new): selection, filling, new checks, both revisions.
- `orchestration/src/ports.rs` and `orchestration/src/revise/mod.rs`: a model port (`ModelCalls`) added to revise's `Ports`.
- `decision/src/{carry,finding}.rs`: `judge_proposals` and the finding kinds.
- `cli/src/{args,commands}.rs`: model and budget flags on `revise`, and `--no-new-checks`.

**Fix alongside** (the last four are specified by O86 to O89 in `docs/v2-orchestration.md`):

- `make check`. The Python lint failures in `adapters/harness/python/harness.py` were fixed in #289 (`d2f7dd0`). The author of this change reported on 2026-12-22 that the Python part of `make check` passed on this replan's branch, under the locked environment (`uv sync --locked`, then `uv run --locked --no-sync` for `ruff format --check`, `ruff check`, `pyright` and `pytest`). The Rust part and the Duke parts were not run for this docs-only change. The first 2A verification runs the whole target.
- The remaining schema minimums that still stop a build: checks, edges, fidelity and obligations. They get the treatment O82 and O83 gave claims and passages in `docs/v2-orchestration.md`: no schema minimum, and the stage refuses and repairs each item, not the whole reply. This is the orchestrator's decision, not an owner choice.
- An answer that reaches the output limit (`MAX_OUTPUT_TOKENS`, 8,192, in `engine/crates/orchestration/src/prompt/mod.rs`) comes back as a truncated reply, which stops the build at the checks stage. The stage must recover, for example by splitting the batch, and not stop the build. This is separate from the owner's stop of the rerun.
- Refusing `revise` across harness versions.
- Moving the check-to-obligation rule into `decision`.

**Evaluation.**

- A blind author with no engine access writes two sealed sets, A and B, on waiting-queue and ledger. Each set has 8 defects, 3 healthy or sound changes and 1 weak requirement on a method the search can test. Set B is opened only for a fix round.
- Build ledger once first, as an unscored trial.
- The owner installs and signs in to the `claude` CLI before Gate 2A. The pre-G3 probe then runs, and the tool-using agent runs at Gate 2A. Its probe and runs count against 2A's limit. Any of its runs that fails because of the runner VM is re-run (`htev eval run --redo` in `hypertrial-targets-eval`) before scoring.
- The change-based baselines in `hypertrial-targets-eval` need ledger support for prompts and the VM image.

**Gate 2A** (three runs per case, blind adjudication)

| Measure | Bar |
| --- | --- |
| Detection | At least 6 of 8 defects in 2 of 3 runs, and no fewer than the one-shot read |
| False findings | None in at least 8 of 9 healthy runs |
| Gaps | Set A's seeded weak requirement (set B's in a fix round), on a searchable method, is proposed as a missing claim in 2 of 3 runs. This replaces the Gaps bar that Phase 1 could not measure. Recorded pass or fail; no fix round before the replay |
| Recheck cost | Cost per confirmed defect no higher than the one-shot read's; recorded, no fix round |
| Tool-using agent | Reported beside the others. No bar |

#### Phase 2B: slim lifecycle and review page

Follow the records and rules of [`docs/v2-phase-2.md`](v2-phase-2.md), limited to the parts below. Everything else there is deferred.

- **`contracts`, one serialized lane.** Person and delegated provenance, status `approved`, and the `decision`, `finding`, `triage`, `confirmation`, `review`, `feedback`, `settings` and `measure` records. A check's content becomes a tagged union with a `trace` variant, so Phase 5 can add a proof variant without a schema change.
- **Approval identity.** `revise/restamp.rs` rewrites the revision of every claim, which changes its digest. Approvals use a digest that ignores revision and status. This lands before any approval code.
- **`decision`.** Approval, ruling, weakening and dependency rules. Breaks an Approved Claim and blocking. Triage routing. Switch-off. The weekly findings budget. Tier selection.
- **`orchestration`.** Triage, then a minimized reproducer, a fresh rerun, two reviews (the first blind) and a suggested fix. Ruling and amendment loops. Fast tier on touched claims, deep tier on command.
- **Review page.** A `hypertrial serve` command on 127.0.0.1, with one page in `ui/` (the directory does not exist yet). The page has a claims inbox grouped and ranked by agents, a findings list with evidence, and the buttons approve, reject, intended, bug, Fix and Not useful. The session and CSRF approach comes from `duke/packages/server/src/auth.ts`, and parts of `duke/packages/web/src/ClaimWorkspace.tsx` and `DecisionDialog.tsx`. `duke/` is not edited. The same actions exist as CLI commands.

**Gate 2B**

- Property tests: no approval without a matching decision, and nothing blocks outside the rule.
- Every sealed weakening is refused. The blind author writes this set during 2A and 2B, as for the triage set.
- At least 16 of 20 sealed triage failures (five per class) are triaged correctly, and no code failure is called a harness failure. The blind author writes this set as a sealed set during 2A and 2B, before this gate.
- The Set A rerun shows no detection loss.
- The owner completes one real session of at most 30 minutes on waiting-queue, and its time is recorded.

#### Phase 3: Go support

**Feasibility trial first, with no model spend.** Follow section 8 of [`docs/v2-notes-go.md`](v2-notes-go.md) on `scheduler`, then on Iceberg-Go's root package.

- Measure cold and warm build time, peak memory and scratch space. The VM has 16 GB, on an 18 GB Mac.
- Sample 20 bug fixes merged before the replay window, and count how many a widened trace could express.
- **Continue if** a warm check takes at most 2 minutes and at least 70% are expressible. Below 70%, the agent brings the owner a sandboxed-test design. If builds are too slow, it brings a smaller scope.

**Build**

1. `contracts`: 64-bit integers, bytes, decimals, lists, maps, structs, nil, multiple returns, error matching, and bound objects as arguments.
2. `repository`: tree-sitter Go behind the `Language` trait, multi-file packages, directory-based symbols, one pinned build configuration. The owner chose tree-sitter on 2026-12-22. The pure-Rust reasoning in `repository/README.md` is updated in the same change.
3. `runner` and `adapters`: a multi-step harness (generate, build, run) with engine-written test files, a pinned Go image with dependencies baked in, one compiled binary reused across checks, and configurable limits. Settle output size and multi-step runs with Lean in mind.
4. `orchestration` and `cli`: remove Python assumptions in `build/inventory.rs`, `prompt/`, `validate/contract.rs`, `validate/traces.rs`, `cli/src/checks.rs` and `cli/src/commands.rs`. Python results must not change.
5. `model`: streaming, needed before any call can run past about 55 seconds. Moved to Phase 2A on 2026-12-23 (O98), because a ledger build needs it.
6. `decision` and `revise`: connect the existing rename matching (`judge_proposals`), since real changes move code.

**Gate 3**

- A new sealed set on `scheduler` and `table-store` (8 defects, 3 healthy), under the 2A Detection and False findings bars, with a reserve set for a fix round.
- An unscored Iceberg-Go trial: one build and five pull requests from before the window. It measures cost per build and per change, identity across real refactors, and the owner's review minutes. Those numbers set the replay's size and repeats.

#### Phase 4: Iceberg-Go replay

**Scope:** `types.go`, `literals.go`, `transforms.go`, `partitions.go` and `schema.go`, about 230 KB of source.

**Freeze in `docs/v2-phase-4.md`, before any run.** That file does not exist yet. It is written at the start of Phase 4.

- **Window after the model's training cutoff** (June 2026 for `claude-opus-5-5`), so the model has not seen the fixes. The draft plan counted 116 commits touching these files since 1 July 2026, enough for 20 to 30 pull requests. That count is not reproduced in this repository, and it must be re-run before the freeze. A model change moves the window.
- **Selection** by a written rule and a fixed seed, about half bug fixes.
- **Inputs.** Every condition gets the same code, docs and a pinned copy of the Iceberg table specification, since many fixes concern behaviour the repository does not document. Pull request titles, descriptions, later history and new tests are removed.
- **Catch rule.** A bug is caught when a confirmed finding names its cause at a replayed revision where the bug is still present.
- Engine commit, models, prices, budget per condition, repeats, use-measure thresholds, and the numbers for "no more false findings".
- The two judges' models and prompts are named in `docs/v2-phase-4.md` before any run.

**Run**

1. Build the network once, at the window's first revision. The owner approves claims in batches on the review page, with delegated work as described below.
2. Replay each change in the fast tier, with deep sweeps at the start, middle and end. The owner answers findings in three or four sessions of up to 90 minutes.
3. Run current practice, the one-shot read and the tool-using agent on the same changes. Both model baselines get the same total budget as Hypertrial, network build included.
4. Two blind agents judge every report without knowing its source. The owner settles the splits, also blind.

**Report:** bugs caught only by Hypertrial, only by a baseline, and by both; false findings; cost per confirmed bug; identity and orphans; action rate; review time; 95% intervals; results with and without delegated approvals; how often drafted rulings changed the owner's answer. It states that one person filled every role and that the judges were agents.

In the replay, Detection, False findings and cost per confirmed bug all count toward the go rule.

**Go rule**, all at the same budget:

- Hypertrial catches at least one confirmed bug that both baselines miss.
- Against each baseline, it catches more bugs that the baseline misses than the baseline catches that it misses.
- It has no more false findings than either baseline, and its cost per confirmed bug is no higher.

With 20 to 30 changes the intervals will be wide. The report says what the sample cannot show. The owner makes the decision.

#### Phases 5 and 6, only after "go"

Each gets its own brief and limit then. After the freeze they can overlap, since they touch different directories.

- **Phase 5.** Freeze the record schema with a version field, golden files and a migration test. Include the proof variant and trusted-base records, so Phase 6 needs no migration. Grow the review page into the six screens, with Vitest and Playwright on recorded responses. The app reads and writes through the engine only.
- **Phase 6.** Carried over from the 2026-12-18 plan, with the proof rules: a deterministic hygiene gate before every proof (V2-009), with trusted-base axioms allowed; refute before prove, with witnesses (V2-010); and cost-based proof selection for high-risk claims. Also put one checker interface over traces and Lean. Port v1's proof checks (`proof_lean.py`, `proof_checker.py`), add one Lean model shared by proofs and trace checks, then refinement edges and trusted-base nodes. Start with the spike in [`docs/v2-notes-lean.md`](v2-notes-lean.md). Its section 2 recommends limiting those axioms to trusted-base modules the owner has accepted, which is not yet decided. Adding Lean must change no claim identity, approval or schema.
- **2.0.0** when the Phase 5 and Phase 6 gates pass and the owner approves the release. The gate criteria for Phases 5 and 6 are set in their briefs.

**After a "no-go":** the orchestrating agent writes up why, with a recommendation to narrow or stop. Phases 5 and 6 do not start.

#### Delegated work

Decided 2026-12-22. Agents may do these parts of the owner's human roles:

- review model and harness changes;
- pre-sort claims;
- make delegated approvals, under the rules below;
- draft rulings on findings.

The owner keeps every other approval and every other ruling.

- **Delegated approvals.** Accepted for `approve` only. A delegated approval covers only claims quoted directly from documentation. The exact test is in [the Phase 2 brief](v2-phase-2.md#decision-rules), where the orchestrator's additions are marked Assumed. An inferred claim is never approved by delegation, so V2-002 and V2-003 are met with this one exception. Each accepted delegated approval is recorded with delegated provenance, not as the owner's, and is listed for the owner to undo.
- **Drafted rulings.** Drafts are not decisions. One finding in five hides its draft until the owner answers. Only the owner's ruling is recorded, as a `ruling` decision. The report shows how often the drafts changed the owner's answer.
- **Reporting.** Every result is reported with and without the delegated approvals, as the replay report requires.

#### Not in this plan

TinyProofs and upstream reports (role D's outlets), CI gating on live repositories, a GitHub integration that posts findings on real pull requests, SMT, TLA+, Verus and Kani backends, binary signing and distribution, and auditing #240 and #241 on v1.

Not needed for 2.0.0, moved past it on 2026-12-22: the second-model challenge (V2-006), mutant scoring (V2-008), model-upgrade replay (V2-021) and the gap cohort (V2-028). Their designed rules are kept in [`docs/v2-phase-2.md`](v2-phase-2.md) under "Deferred".

#### Merging

Pull requests that touch only `engine/`, `ui/` or `docs/` in this repository, and accepted pull requests in `hypertrial-targets-eval`, are merged by the orchestrating agent once they are accepted:

- an independent code review, with every must-fix closed;
- a verifier's acceptance of the exact tip commit, after `main` is merged in;
- a passing hosted check, where the repository runs one for the files changed. Engine changes have none, since there is no hosted engine check (2026-12-22). For them, the verifier's local `make check` run on the exact commit stands in.

Anything that touches v1, CI configuration, `AGENTS.md`, `PROJECT_AGENT.md`, `tests/test_lean_ci.py` or model credit waits for the owner. Phase tags are pushed after the owner's gate decision. Pinned container images are built, and Notion pages are updated, without asking.

#### How every change is made

- **Spec first.** Each phase starts with a brief, `docs/v2-phase-N.md` (scope by requirement ID, record changes, pass bars, exit criterion), reviewed and merged before code. Phase 1's brief is `docs/v2-prototype.md`. Phase 2's is `docs/v2-phase-2.md`.
- **Pipeline per change.** `implementer` writes, `test-engineer` adds tests, `code-reviewer` reviews, `verifier` runs the gates. Findings go back to the implementer. No agent reviews its own work, and two agents never write the same files at once.
- **One PR per coherent change**, merged under the rule above.
- **Gates.** `make check` and `make ci` cover `engine/` and `ui/` as well as v1. Docker-dependent tests run through a v2 equivalent of `scripts/verify-docker`, and a change that needs the runner is incomplete without it.
- **Spend.** No comparison run starts without that phase's limit, and its frozen revision, models and prices recorded in the brief.

#### Limits that stay

v1, `duke/`, CI files, `AGENTS.md` and `PROJECT_AGENT.md` need the owner. Target code runs only in the VM. Engine implementers never see evaluator material. Agents never handle keys or passwords.

#### Owner's steps

- approve each phase brief and its limit;
- install and sign in to the `claude` CLI before Gate 2A;
- keep the laptop open during live runs;
- do the review sessions;
- make the gate decisions.

#### Main risks

| Risk | Earliest signal | Response |
| --- | --- | --- |
| New checks still miss defects | Gate 2A | One fix round, then narrow or stop |
| Go builds too slow or memory-heavy | Phase 3 trial, no model cost | Smaller scope or reused binaries |
| Traces cannot express Go behaviour | Phase 3 trial | Sandboxed test design for the owner's approval |
| The Iceberg-Go build uses up the budget | Phase 3 trial build | Fewer files or changes, or a higher limit from the owner |
| Claims lose identity in real refactors | Phase 3 trial | Fix rename matching before the replay |
| The owner's review time runs out | Gate 2B timing | Fewer, better-ranked claims |
| Drafted rulings bias the owner's answers | Phase 4 report | The report shows how often drafts changed answers |
| Delegated approvals weaken V2-002 and V2-003 | Phase 4 report | Results with and without them; each one listed for undoing |
| No hosted engine check | Every engine change | The verifier's local run on the exact commit |

Also standing, and not new in 2026-12-22:

- **Traces cannot express everything.** v1's known limit: tuples, identity, concurrency. Gaps this causes are reported as coverage gaps, not hidden. Sandboxed model-written tests stay a later option behind the checker interface.
- **Identity may not survive refactoring.** The Phase 1 cohort tests it weakly, so the Phase 3 trial and the replay's real pull requests are the first real test.
- **The executable model and harness for the replay subsystem may take months.** CCF's trace mapping took about two engineer-months. The Phase 3 trial gives the first measure of this.
- **One person in five roles** makes review time and use measures a single-subject result. The report says so.
- **The v1 freeze leaves #240 and #241 unaudited on `main`.** The baseline is the tag, so this does not affect comparisons.

#### Verification

- **Each change:** `make check` green on the exact commit: `cargo fmt --check`, `clippy` with warnings denied, the full `cargo test` suite, and the Python checks for v1. Runner tests run in the VM when `runner` or `adapters` change. `tsc`, Vitest and Playwright cover `ui/`.
- **Each gate:** a pre-registered plan, sealed cases, blind judging, and each bar recorded against a named commit by a verifier who wrote none of the code.
- **Records:** schema validation and exact sentence regeneration on a fixture network; a test that a check without a failing control and witness is refused; a property test that `decision` is deterministic.
- **End to end, after Phase 2B:** build, revise, review page and report on waiting-queue `246b8b2`, with the results scored by a blind adjudicator. The same on `scheduler` after Phase 3.
- **End to end, Phase 4:** the replay report, reproduced from the frozen pull-request list and engine tag.
- **Notion:** each edited page is refetched and checked by a second agent against this plan and the repository.

**First step after approval:** resume the Phase 1 rerun. Done on 2026-12-22, by discarding the interrupted build and building it again, as the rerun's deviations record.
