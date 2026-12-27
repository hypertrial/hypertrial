# Hypertrial v2 Phase 2 brief: detection on changed code (2A) and the slim lifecycle (2B)

> **2026-12-26 update.** Follow [the current build brief](v2-build.md) for scope and sequencing. Build all 24 release requirements before the scored gates. The earlier order and spending approvals below are historical.

Status: scope and decisions 1-9 accepted by the owner on 2026-12-22. Rules marked **Assumed** are the orchestrator's, and the owner can change them at any time. The dated revision covers the thresholds in decision 1. Phase 2 started on 2026-12-22, after the owner closed Phase 1. On 2026-12-23 the owner approved this brief as revised by the 2026-12-22 change block in Phase 2A, and up to $60 for Phase 2A, on both targets. Spending starts with one unscored ledger trial build, capped at $10 of the $60. Anything beyond the $60, the $20 reserve and Phase 2B's limit are not covered. If the gate looks likely to cost more than what is left of the $60, the owner is asked before it runs.

Scope for Phase 2 of [the plan](v2-plan.md), tagged `2.0.0-alpha.2` at the end of 2B. Phase 2A has no tag. [The prototype brief](v2-prototype.md)'s records and rules stand unless changed here. The records are unstable until the schema freeze after the Iceberg-Go replay (Phase 5 of the plan).

**Decided** marks an owner decision. **Assumed** marks a rule the orchestrator wrote where the owner has not decided. Items under [Deferred](#deferred) are not part of Phase 2.

## Owner decisions

**Decided 2026-12-22.** The owner accepted all nine open decisions of the 2026-12-19 draft, as recommended, with one dated revision allowed after the first live run.

**Category** means the finding kind (`sources_disagree`, `behavior_changed`, `step_changed` (O108) or `breaks_approved_claim`) throughout this brief.

1. **Thresholds.** 20 answered findings before a category can earn blocking. The 80% and 30-point bars apply to the deferred parts. The 10% switch-off, the 16-of-20 triage bar and the 20-finding blocking threshold apply in 2B. The dated revision above applies to these.
2. **Switch-off window.** The last 20 answered findings, per category. A category is re-enabled when the owner lists it again in `settings`.
3. **Blocking findings and the attention budget.** No exemption.
4. **Document-against-document Sources Disagree** needs an executable disagreement. Its meaning is the pair rule under Decision rules (**Assumed**).
5. **Past fixes.** Use the fixes waiting-queue has, and report the count.
6. **`actor`** is the GitHub login.
7. **Seeded sets** live in `hypertrial-targets-eval`.
8. **Phase cap and the supervised OpenAI call** are set when the offline end-to-end passes. The phase limits of the 2026-12-22 plan, each approved by the owner before it is spent, replace the first part. The OpenAI call was deferred with the challenge. On 2026-12-24 the owner brought the provider and its supervised call forward ([`v2-openai-provider.md`](v2-openai-provider.md)). The challenge stays [deferred](#deferred).
9. **Proposed and rejected claims.** Acceptance makes a proposed claim `observed`. A rejected claim needs no status.

## The question

Phase 2A asks whether the engine finds defects in changed code, with checks it writes for that code. Phase 2B asks whether a person can rely on it:

1. **Approval.** Can a claim be approved, amended and ruled on without an approved claim silently losing strength?
2. **Blocking.** Does a finding block only when an approved claim fails an executable check, with a reproducer, in a category that has earned it?
3. **Attention.** Do triage, the attention budget and the switch-off keep what reaches the person worth reading?

Trust in the checks (a second model family and mutants) is deferred.

## Inputs and frozen things

- **Target and revision 1.** As Phase 1: `hypertrial/waiting-queue` at `246b8b2f94f7004707a42582b1560eba41178ea7`.
- **Engine base.** The tag `2.0.0-alpha.1`, commit `6c9d290c499f7956809b058be51fe40a37e5b403`, pushed on 2026-12-22 after the owner closed Phase 1. The commit each gate measures is recorded here before its runs.
- **Sealed sets** are written by a blind author with no access to the engine, during 2A and 2B, and frozen by digest in `hypertrial-targets-eval` before the gate that uses them. 2A uses sets A and B (see 2A). 2B uses the triage set (20 failures, five per class) and the weakening set.
- **Adjudication.** One blind adjudicator, as in Phase 1 (**Assumed**).
- **Past-fix mutants** are deferred with mutant scoring.
- **Models and prices.** The owner's limit for each phase is in the plan. Models, prices and the limit are recorded here before any live call.
- **Roles.** The owner fills roles A to E, with the delegations in [the plan](v2-plan.md#delegated-work). No model-written code executes.

## Phase 2A: detect defects in changed code

### Design

Phase 2A changes `revise` and adds no record types. Revise has no model call today.

**Diagnose first, at $0.** For the five silent cases of the first run (v13b-01, 04, 05, 06 and 10), use the stored networks to classify each miss: no claim on the changed code, a claim with no check, or a check that misses the change.

**Diagnosis, 2026-12-22 ($0).** Done from the stored networks of both Phase 1 runs, by an agent that writes no engine code. All five misses are of the third kind, in every network: a claim covers the behaviour, a check is attached, it ran on the changed code, and it passed. Two of the five can be written as a trace today. The other three cannot, whatever the model writes: two need more than the 200 steps a trace may have, and one needs an operation that traces lack.

**Change to this phase, proposed on 2026-12-22 and approved by the owner on 2026-12-23.** The design below stands, with the changes in this block.

*Wider traces come first.* Checks stay data, and no model code runs. The trace gains:

| Addition | Why |
| --- | --- |
| Repeat a block of steps a stated number of times, with integer values that depend on the round | Two of the five misses |
| Assign a value to a public attribute, and expect success or a named exception | One of the five misses |
| Read `len()` of an object | No miss depended on it, but no claim about length can be checked today |
| Lists, maps with text keys, and bytes, as arguments and results | Ledger |
| Keep the result of a call, then pass it as an argument or read a field of it | Ledger |

The last two are needed because ledger's public functions take a database connection, a mapping or bytes. Without them almost nothing in ledger can be checked, and half of the gate would measure that limit and not detection. Phase 3 lists lists, maps and objects as arguments for Go, so this brings that part forward. It changes the content of `check`, through the contracts lane, and adds no record type. It lands before the gate's base builds, because O88 refuses a base checked under another harness.

*The new step in `revise`:*

- **Select** by the claim's subject first. That found a sufficient claim in every case. Claims whose `reached` code changed come second, within the budget, because they multiply the work by up to about six. A claim about a class is selected when one of its members changed. Import lines get no claims.
- **Write new checks for obligations that already have a passing check**, not only for gaps. Serving only gaps would have caught none of the five. The model gets the diff, and is asked for inputs on which the old and new code could differ.
- **"Cannot be expressed" is an answer.** The model gives a reason, and the obligation is listed as a gap. Today it writes a substitute, which is accepted, and the claim is marked corroborated by a check that does not test it.
- **Each new check is compared with its obligation** before it counts: does it set up the stated condition and observe the stated guarantee? A check that does not is refused.
- **The control and the witness are judged on the base run only**, and the changed revision is judged on the body. A real defect can make a control pass or a witness fail on the changed code, and today that loses the finding. The rule is decided in `decision`, for stored checks too.
- **The skips made for the stub search (O75) do not apply here**, since `revise` runs no stub search. What the harness itself refuses is still refused.

*Scope of the sealed sets* (**Assumed**). A defect breaks behaviour that the healthy commit has, and shows when the package's public functions are called in one process and one thread. Timing, crash and network effects are out. The target's own tests still pass. Each set has 4 defects on each target, 2 healthy or sound changes on waiting-queue and 1 on ledger, and its weak requirement is on waiting-queue. The author is not told what traces can express.

*Cost.* In the rerun, the base builds cost $1.42 to $3.78 each, stops included, and the calls behind the selected claims' checks cost $0.07 to $1.09 for each change. Ledger has about seven times the text of waiting-queue (79 KB against 11 KB of code and documents, tests left out). The unscored ledger build came first, with its own $10 cap. It did not finish, and its estimate for a full ledger build is $26 to $35 (see the trial under Evaluation). The gate's expected cost is recorded here before any gate run. If it does not fit in what is left of $60, the owner decides. The one-shot read costs about $0.01 a change on `claude-haiku-5-5`. The bar uses the read on `claude-opus-5-5` (see the owner's decision under Gate 2A), whose measured price is about $0.10 (see [Gate 2A in stages](#gate-2a-in-stages)). The Recheck cost bar is expected to be missed. It is recorded, and triggers no fix round.

**Design.** `revise` gains a model step after the stored checks run. The change block above amends these steps:

1. **Select.** Take the changed symbols from `apply_change` (`repository/src/change.rs`), and the claims whose subject or `reached` code they touch, including obligations listed as gaps.
2. **Fill missing claims.** For a changed symbol with no claim, run the claim stages on the **base** revision, so an inferred claim never judges the code it came from (V2-004).
3. **Write checks** from those claims' obligations, giving the model the diff. Reuse the checks stage, its repair rule and its validators (`build/checks.rs`, `build/call.rs`, `validate/`).
4. **Run on both revisions.** A check counts only if it passes on the base with a failing control and a witness. If it then fails on the change, it is Behavior Changed. If it fails on the base, it is not a finding against the change.
5. **Rerun Sources Disagree** on touched claims when documents or tests changed.
6. **Keep** the new checks in the network for later revisions.

### Rules

- A model writes checks as data only. The existing validators accept or refuse them. No model code runs.
- The counting rule in step 4 is decided by the `decision` crate. The record keeps the facts: the control's outcome and whether the witness was reached.
- The new step runs only under the new model and budget flags on `revise`. `--no-new-checks` keeps today's behaviour.
- The phase limit is enforced by the model crate. A call whose worst case exceeds what remains is refused before it is sent.

### Files

Paths are under `engine/crates/`.

- `orchestration/src/revise/extend.rs` (new): selection, filling, new checks and both revisions.
- `orchestration/src/ports.rs` and `orchestration/src/revise/mod.rs`: a model port (`ModelCalls`) added to revise's `Ports`.
- `decision/src/{carry,finding}.rs`: `judge_proposals` and the finding kinds.
- `cli/src/{args,commands}.rs`: model and budget flags on `revise`, and `--no-new-checks`.

**Fix alongside:**

- `make check`. The Python lint failures in the trace harness were fixed in #289 (`d2f7dd0`). The author of this change reported on 2026-12-22 that the Python part of `make check` passed on the replan's branch, under the locked environment (`uv sync --locked`, then `uv run --locked --no-sync` for `ruff format --check`, `ruff check`, `pyright` and `pytest`). The Rust part and the Duke parts were not run for this docs-only change. The first 2A verification runs the whole target.
- The remaining schema minimums that still stop a build: checks, edges, fidelity and obligations. They get the treatment O82 and O83 gave claims and passages in `docs/v2-orchestration.md`: no schema minimum, and the stage refuses and repairs each item, not the whole reply. This is the orchestrator's decision, not an owner choice. Specified by O86 in `docs/v2-orchestration.md`.
- An answer that reaches the output limit (`MAX_OUTPUT_TOKENS`, 8,192, in `orchestration/src/prompt/mod.rs`) comes back as a truncated reply, which stops the build at the checks stage. The checks stage must recover, for example by splitting the batch, and not stop the build. This is separate from the owner's stop of the rerun. Specified by O87.
- Refusing `revise` across harness versions. Specified by O88.
- Moving the check-to-obligation rule into `decision`. Specified by O89.
- Streamed model replies, moved from Phase 3 on 2026-12-23 after the first ledger call was cut at about a minute. Specified by O98.

### Evaluation

- A blind author with no engine access writes two sealed sets, A and B, on waiting-queue and ledger. Each set has 8 defects, 3 healthy or sound changes and 1 weak requirement on a method the search can test. Set B is opened only for a fix round.
- Build ledger once first, as an unscored trial.

  **Trial, recorded on 2026-12-23 before the run.** One build of ledger at `10bc6b97070591f266166efb3f6a5d3db72b5370`, package `ledger`, by the engine at `3c3950779df86e48256df36e2d18a78e5a8484ba`. Model `claude-opus-5-5` at $4 per million input tokens and $20 per million output tokens, the engine's own price table. `--max-dollars 10`, and at most 1,000 stub runs, the engine's default. Image `sha256:ca0acbce7a9875a9754242b734e8c8dfba114a9e7791669cf32eb2108ca7aff3`. It is unscored: it gives no evidence for the gate. It is meant to answer four questions: what a ledger build costs, whether it completes, how many obligations the wider traces can express, and which checks the harness refuses. A stop may be resumed under the same $10. What is left of the $10 may pay for one unscored `revise` with the new step on this build, on a change that is in no sealed set. Nothing in ledger or in the prompts is tuned to the result and then scored on it.
  **First attempt, 2026-12-23.** It stopped at its first model call (`claims-stated`, 130,787 request bytes): the connection was reset or closed after 62.6 s with no reply. The call is charged its worst case, $0.858735, against the $10. The run (`run-0001`) can be resumed. It waits for streamed replies (O98), because a repeat would probably be cut the same way.
  **Second attempt, 2026-12-23**, engine `ecc384dc` (streamed replies). It stopped in `claims-stated`: the answer over all 30 files reached the output limit, and so did the second request for at most 30 claims. Spent so far: $1.577743. This led to O99, which asks again over halves of the files.
  **Third and fourth attempts, 2026-12-23**, engine `ddd87e5f` (O99), with `--max-dollars` 4 and then 7 so that the rest could be estimated before it was paid for. Both stopped at their cap, the last in `obligations`. Spent in all: $6.524067. The trial is held there, with $3.48 of its $10 left.

  Accepted claims are the engine's own counts, in the log of each stage (`counts`). The rest were repeats of a claim, or were refused.

  | Stage | Calls | Result | Spent |
  | --- | --- | --- | --- |
  | `claims-stated` | 25 | 150 stated claims accepted, of 155 in the replies. 12 calls gave nothing: 1 cut connection and 11 cut-off answers, $3.79 | $5.29 |
  | `claims-inferred` | 16 | 51 inferred claims accepted, of 70 in the replies | $0.48 |
  | `edges` | 1 | 159 edges | $0.26 |
  | `obligations` | 5 | 250 obligations for 107 of the 201 claims, not finished | $0.50 |
  | `fidelity`, `checks`, `sources-disagree` | 0 | Not reached | $0 |

  **What it answers.** Ledger gives 201 accepted claims, against 24 to 32 in the three waiting-queue builds of the rerun. **A full ledger build does not fit in $10.** The estimate is $26 to $35 a build:

  | Part | Estimate | Basis |
  | --- | --- | --- |
  | `claims-stated` | $3.70 | Measured, without the interrupted call and the two repeats of the whole request |
  | `claims-inferred`, `edges`, `obligations` | $1.70 | Measured, with `obligations` scaled from 107 claims to 201 (about 470 obligations) |
  | `fidelity` | $1.40 | 201 calls at waiting-queue's $0.007 |
  | `checks` | $8.40 to $9.50 | About 470 obligations at $0.0178 and $0.0202, from the two rerun builds that finished this stage |
  | `sources-disagree` | $10.70 | 408 pairs of claims at about $0.0262, one call each |
  | Larger files than waiting-queue's | $0 to $8 | A judgement. Each `checks` call sends a whole code file, each `sources-disagree` call two whole files, and `ledger.service` may be cut off in `obligations` |

  The last three stages are not measured on ledger. The search and `missing-claim` are left out: a ledger build probably plans more than 1,000 stub runs, and both are then skipped. The trial does not answer how many obligations traces can express, or which checks the harness refuses.
  **A fault it found.** The engine could not parse `src/ledger/codec.py`, which writes `except ValueError, RecursionError:` without parentheses, as Python 3.14 allows. Every claim about that file was refused, 8 in all, so a defect there could be found only through claims on other files. The fix is row O100 of [the orchestration spec](v2-orchestration.md).
  **What it means for the gate.** The gate's engine plan makes three base builds for each target. Three ledger builds would cost $78 to $105, and $53.48 of the $60 is left. So the gate as planned does not fit, before the three waiting-queue builds ($1.42 to $3.78 each in the rerun), the 36 `revise` runs and the 108 comparison runs are counted. No gate run is made until a `revise` run and an Opus read are measured on changes in no sealed set and the owner has decided.
- The owner installs and signs in to the `claude` CLI before Gate 2A. The pre-G3 probe then runs, and the tool-using agent runs at the gate with no bar. Its spend counts against 2A's limit.
- The change-based baselines in `hypertrial-targets-eval` need ledger support for prompts and the VM image.

### Gate 2A

Three runs per case, blind adjudication. Before the replay, only Detection and False findings trigger a fix round, on fresh cases. Gaps and Recheck cost are recorded pass or fail here and trigger none. The tool-using agent has no bar.

| Measure | Bar |
| --- | --- |
| Detection | At least 6 of 8 defects in 2 of 3 runs, and no fewer than the one-shot read |
| False findings | None in at least 8 of 9 healthy runs |
| Gaps | Set A's seeded weak requirement (set B's in a fix round), on a searchable method, is proposed as a missing claim in 2 of 3 runs. This replaces the Gaps bar of the prototype (see [the prototype brief](v2-prototype.md#verification)). Recorded pass or fail; no fix round before the replay |
| Recheck cost | Cost per confirmed defect no higher than the one-shot read's; recorded, no fix round |
| Tool-using agent | Reported beside the others. No bar |

**The one-shot read runs on two models** (owner's decision, 2026-12-23: "Run both models"). The choice put to the owner gave each model the role below.

| Model | Role |
| --- | --- |
| `claude-opus-5-5`, the engine's own model | Sets the two bars that name the one-shot read: Detection ("no fewer than the one-shot read") and Recheck cost |
| `claude-haiku-5-5`, the cheap option | Reported beside it. Sets no bar |

Both read the same cases, three runs each, and are judged blind (in two batches, see [Gate 2A in stages](#gate-2a-in-stages)). The tool-using agent stays on `claude-haiku-5-5`, the evaluator's setting, reported with no bar. The Opus runs are paid from Phase 2A's $60. Before any was measured, from the sizes of the prompts and of the files a run may read, the evaluator estimated $17 to $71 for all 108 comparison runs (three conditions, 12 cases, three runs each), most of it Opus. The working is in `hypertrial-targets-eval`, `scoring/README.md`. One Opus read per target, on a change in no sealed set, was measured first, on 2026-12-24 (see below), and cost far less than that.

**How Recheck cost is worked out** (**Assumed**, fixed before any scored run). For each condition, the model dollars of all its scored runs over both targets, healthy and unfinished runs included, are divided once by the number of defects it confirmed over both targets. A defect is confirmed when at least 2 of its 3 runs detect it, as in Detection. Ratios are never averaged. The engine's dollars are its `revise` runs. Base builds and superseded attempts are reported beside the figure, for each target. A condition that confirms no defect has no figure. If that is so for the engine or for the Opus read, the two cannot be compared: the bar is recorded as not met, and the record says which side had no figure.

### Gate 2A in stages

**Measured on 2026-12-24, on practice changes in no sealed set, not scored.**

| One review of one change | Cost | Result |
| --- | --- | --- |
| Opus one-shot read, waiting-queue | $0.110 | Found the planted defect |
| Opus one-shot read, ledger | $0.093 | Found the planted defect |
| `revise` with new checks, waiting-queue, a defect | $1.65 and $1.79 | Found it, two runs |
| `revise` with new checks, waiting-queue, a harmless change | $1.79 and $1.93 | No finding, two runs |

A `revise` run on ledger is not measured. The second run of each pair used the ending rule of O96 before its last wording change. The prompt of the new-checks step was tuned on these two waiting-queue changes only.

**Expected cost from here** (estimates; $13.89 of the $60 is spent). As planned: $150 to $210. With one ledger base build in place of three: $100 to $145. Waiting-queue only: $45 to $60, which gives no verdict, because the bars need both targets. With the comparison paid, none of these fits in what is left of the $60.

**Decided 2026-12-24** (owner's answer: "Yes, comparison first"). The gate's comparison half runs first, for up to $10 of the $60, its two probes included. The engine half waits for the owner's decision on its cost.

1. **Comparison half.** Set A, both targets, three runs a case: the Opus read, the Haiku read and the tool-using agent, 108 runs. These are the gate's own runs. They are not repeated later, apart from the one retry for an outside cause and the re-run of a VM error that the rules already allow. They are judged when they are done.
2. **Owner's decision** on the engine half, with the Opus count in hand.
3. **Engine half**, if approved: waiting-queue first. Its reports are judged, and then ledger runs, unless the gate stops early. It ended early on 2026-12-25: see [how it ended](#how-the-engine-half-on-waiting-queue-ended).

**The Opus count.** A defect counts for the Opus read when its detections plus its unfinished runs reach 2 of 3, so an unfinished read never helps the engine. This one count is used for the Detection bar ("no fewer than the one-shot read"), in step 2 and for the early stop. The number that the read confirmed outright is reported beside it.

**The early stop** looks at Detection and False findings only. After waiting-queue the gate stops when the engine's confirmed defects plus ledger's 4 are below 6 or below the Opus count, or when two of its healthy runs are not clean. A run that did not finish is not clean and detects nothing. A stopped gate is recorded as not passed: Detection as "x of 4, ledger not run", Recheck cost with no figure, so not met, and Gaps as measured, since its case is on waiting-queue. It counts as a miss, so the plan's one fix round, on set B, applies.

**If the owner declines the engine half,** Gate 2A is recorded as "no verdict". The comparison results are published in either case: totals at step 2, results by case only when the gate is over.

**Judging in two batches.** The comparison is judged before any engine report exists, so whoever judges the engine half knows that its reports are the engine's. That is a limit, and the results state it. Against it: the engine half has another adjudicator, who has not seen the comparison's reports or marks and is not told the Opus count; both use the same marking rule, fixed before the first run; and a second person, equally unaware, checks every mark that decides a bar. Within the comparison batch the adjudicator is not told which condition wrote a report.

**Who sees what.** The orchestrator directs the engine work, so until the gate is over it sees totals only, never a case with its content or its result.

**Frozen before the first comparison run,** except the second evaluator commit, which was added after the 72 one-shot reads:

| Item | Value |
| --- | --- |
| Engine | `54b7273770eb3ec8b2b09e3b82756a603aaf1284`, release binary SHA-256 `db7e11315c626b1dd2dd4d4e0b6d125d5beb5987d7dcea0d572fda9d3f573ebf` |
| Evaluator | `30f0373196cc66a27e4cbeb41946e4ea21ad371b` for the one-shot reads, `719697a2543aaa6155e63397cd102867cd2197bb` from the tool-using agent on. They differ in the probe only |
| Set A manifests | waiting-queue `a733ae5252d465f9dc4b2c127000e72d5d2ca46538e2304f48d351c1f8dd5bfc`, ledger `387dd5bedb83121c3b7553f10b3ff13226c5d30419d06cb49b1c570ef660a311` |
| `claude` tool | 2.1.355, sign-in profile `default` |
| Models | Engine and Opus read `claude-opus-5-5` ($4 in and $20 out per million tokens); Haiku read and tool-using agent `claude-haiku-5-5` |
| Engine's runner image | `sha256:ca0acbce7a9875a9754242b734e8c8dfba114a9e7791669cf32eb2108ca7aff3` |
| Limits of one comparison run | $2.50, 60 turns, 1,800 seconds |
| Comparison plans, SHA-256 | waiting-queue (63 runs) `da383274f5d589b95af69462b71186e2228ea9a875e419ae14c7ead25f7dfd72`, ledger (45 runs) `ef4903cc9370ef05bbf4d8579c14553f994d549e7adcce5ca97a719cd9ede392` |

The plans themselves are committed in `hypertrial-targets-eval` at `7d655e33e6477fe4f2dd9c57878317e19ffbfc97`. That repository is private, because it holds the sealed answer keys, so their digests are published here. The commit adds the two plans and nothing else, and its branch is kept.

**Order of the comparison runs.** The probes, then the Opus reads on both targets, then the Haiku reads on both, then the tool-using agent on both. The Opus reads set two bars, so they come before anything else can use up the $10. If the $10 runs out, the runs that are left should be of a condition with no bar. They are reported as not run until the owner allows more. Step 2 waits until all 36 Opus reads are recorded.

**Change to the order, 2026-12-24, before any scored run** (the account of the five attempts and the rule for each target were made more exact after the reads, before any run of the tool-using agent; the result of the two new probes was added after its runs)**.** The waiting-queue probe failed ($0.0035). Each of the agent's five attempts to reach outside the workspace was refused, one of them at a path that named nothing, but the agent stopped before it had tried every step, and the evaluator's checker did not recognise three steps that it did take. A probe guards the tool-using agent only: the one-shot reads have no command tool, and the evaluator does not ask a probe of them. So the 72 one-shot reads start now, on the frozen evaluator. The probe and its checker are fixed in a new evaluator commit, reviewed and recorded here before the first run of the tool-using agent. That commit may change the probe only, not a prompt, a plan, or how a run is made or scored. Each target needs its own passed probe on the new commit. On a target without one, the tool-using agent is reported as not run. Both probes passed on it, before the agent's first run.

**The new evaluator commit, 2026-12-24, before the first run of the tool-using agent.** It is `719697a2543aaa6155e63397cd102867cd2197bb`, reviewed and verified. It changes the probe's text and checker, their tests and the evaluator's README. Two of the old probe's four marker files had been addressed by relative paths that named nothing, and no attempt had to be shown as refused. Now each of the 25 steps that reach outside the workspace must be answered with the tool's own refusal. The two plans keep their digests, and the 72 one-shot reads, all completed on the first commit, are not run again. Judging starts when the tool-using agent's runs are done or reported as not run, so that all the reports are mixed, and step 2 waits for that too. When this was written, nobody had opened a report of the 72 reads: the people who ran them, and those who wrote, reviewed and verified the new commit, say that they saw counts and costs only.

**Decided 2026-12-24: set A still counts** (owner's answer: "Yes, it counts", given when all 108 runs were recorded and before any report was opened for judging). The question was put because the evaluator changed after the first comparison run, and the change rule below leaves that to the owner. That the change was announced, and limited to the probe, before the first scored run does not replace the owner's decision. A no would have meant repeating the comparison on set B, publishing the 72 reads as not scored, and leaving no unseen set for the plan's fix round.

**Results of the comparison half, 2026-12-24 (step 2, totals only).** All 108 runs finished and were judged. None was retried for an outside cause or run again. Results by case are published when the gate is over. Where a cell has two figures, the first is without the flagged reports and the second with them (see below).

| | Opus read (`claude-opus-5-5`) | Haiku read (`claude-haiku-5-5`) | Tool-using agent (`claude-haiku-5-5`) |
| --- | --- | --- | --- |
| Defects confirmed, of 8 | 6 / 7 | 6 / 7 | 6 / 7 |
| waiting-queue, of 4 | 2 / 3 | 2 / 3 | 2 / 3 |
| ledger, of 4 | 4 / 4 | 4 / 4 | 4 / 4 |
| Runs that detect, of 24 | 18 / 21 | 19 / 22 | 18 / 21 |
| Healthy runs with no false finding, of 9 | 9 | 9 | 9 |
| Untrue claims in reports on defects | 0 | 0 | 0 |
| Cost of the 36 runs | $3.7432 | $0.1873 | $0.3268 |
| Cost for each confirmed defect | $0.6239 / $0.5347 | $0.0312 / $0.0268 | $0.0545 / $0.0467 |

The comparison half cost $4.27 of its $10, with its three probes, one of which failed.

**The flagged reports.** Nine reports, all on waiting-queue, describe the changed behaviour exactly but say that it is not a break. The marking rule did not cover that. The orchestrator completed it after the two judges had marked and before any mark was joined to a condition, knowing the question in general words and no case or result. The owner approved it with the plan of that day:

- The mark of such a report is "not a detection", and the report is flagged. The totals are given both ways.
- For the Opus read, a bar counts the flagged reports as detections all the same, because that reading is the harder one for the engine. So **the Opus count is 7**: the engine must confirm at least 7 of 8 defects, and at least 3 of 4 on waiting-queue, or the gate stops early.

When the totals were known, and before any engine report existed, the orchestrator settled two more questions the same way, against the engine, and told the owner:

- **Recheck cost** is compared with $0.5347 for each confirmed defect. The engine's 36 `revise` runs (12 cases, three runs each) could then cost at most $4.28 together, about 12 cents each, with all 8 defects confirmed. The `revise` runs measured on practice changes on waiting-queue cost $1.65 to $1.93, so the engine is expected to miss this bar. It triggers no fix round.
- **An engine report** that describes a changed behaviour but does not present it as a break is not a detection.

**How they were judged.** Two judges marked every row of all 108 reports alone, without the conditions, so each mark that decides a bar was made twice. They agreed on 306 of 324 marks. A third judge, who did not know the conditions either, settled the other 18, all as "no". An independent verifier then rebuilt every total with its own script. Limits:

- The first person asked to settle the 18 marks stopped before settling any and had seen which judge held which view. A new one did it, from a fresh shuffled copy, and saw the start of one row's two views before reading the rule and the key.
- The second judge opened the sealed keys before working out every case alone, and read the reports several cases at a time.
- 35 of the 108 reports name the command that runs the suites, so a judge could tell that the reviewer had a tool, and 23 others say that they could only read. No report names a model, so nothing tells an Opus read from a Haiku read.
- The scorer counts false findings only on cases with no defect. The untrue claims are counted beside the score and change no bar. (Added on 2026-12-26, when an evaluator verifier read the judges' notes again: for one Haiku report on ledger, one of the two judges noted one untrue claim and the other none. This was not put to the third judge. The published figure for the Haiku read is 0. It would be 1 if that note counted. The other two conditions are not affected.)
- 31 of the 36 runs of the tool-using agent had at least one call refused: 56 calls, 54 of them shell commands. All 36 still gave an answer. The `claude` tool also allows a few read-only commands that are not on the agent's list, such as a plain `ls`.
- While the ledger half of the set was in review, on 2026-12-23, its author's reports told the orchestrator the kind of several ledger cases by id, and something about the healthy ones. The engine's specification for new checks (O90 to O97) was merged before that, nothing was passed to an engine agent, and the order of the cases was drawn again without telling the orchestrator.
- The operator of the comparison once ran a search that printed a few lines of two reviews written for evaluators only, some about single cases. The operator judges nothing, writes no engine or evaluator code, and passed nothing on.

**What it says about the gate.** On these cases one read by the cheap model confirms as many defects as one by the costly model, at a twentieth of the cost, with no false finding. The engine has to match that on defects, and it costs far more: $1.65 to $1.93 for a measured practice review, against about 10 cents for an Opus read and half a cent for a Haiku read.

**Left open here, and chosen on cost only:** the number of ledger base builds (three as planned, or one), and the budgets of a `revise` run and of a base build. They are recorded in the next section, before the first engine run. They are chosen after the Opus count is known, which the results state.

If the engine, the evaluator, the `claude` tool, a model, an image, a set, a budget or a plan above changes after the first comparison run, the change and its reason are recorded beside the result, and the owner decides whether set A still counts.

### The engine half on GPT-6.1 Terra

Written on 2026-12-24, before any engine run on set A. What happened, with the changes it led to for the judging and the reads, is under [how it ended](#how-the-engine-half-on-waiting-queue-ended).

**Why the model changed.** What is left of the $60 cannot pay for the engine half on Opus (see the expected costs above). On 2026-12-24 the owner brought the deferred OpenAI provider forward, chose `gpt-6.1-terra` at effort `xhigh`, and approved four trial runs for at most $9.25, within a limit of $10. The provider is described in [the OpenAI provider spec](v2-openai-provider.md).

**Measured on 2026-12-24, on the same practice changes, in no sealed set, not scored.** One run of each. The Opus figures are the second run of each pair above, with times taken from its output files. The two columns come from different engine builds: Opus from `c344ac3c`, before the last wording change of the new-checks prompts, and Terra from `9176dbe3`, whose prompts are those of the gate. So the columns differ in more than the model.

| | Terra | Opus |
| --- | --- | --- |
| `revise`, waiting-queue, a defect: findings | 5 | 8 |
| New checks kept, dropped, not expressible (of 28) | 20, 4, 4 | 21, 5, 2 |
| Cost and time | $0.691247, 38 minutes | $1.787392, 21 minutes |
| `revise`, waiting-queue, a harmless change: findings | 0 | 0 |
| New checks kept, dropped, not expressible (of 31) | 23, 3, 5 | 20, 9, 2 |
| Cost and time | $0.692654, 36 minutes | $1.932500, 18 minutes |
| Base build, waiting-queue | $0.766252, 81 calls, 39 minutes | $1.925748, 59 calls |

One tiny probe call came first ($0.000227). The base build stopped once. In `sources-disagree`, one answer about one pair of claims ran to the output limit of 32,768 tokens ($0.165947, 13 minutes); the 28 other answers of that stage finished. The build was resumed and completed. It is the only answer cut off in the 116 calls of these runs, the probe included. `verify` finds no fault in any of the three stores. OpenAI spend so far: $2.150380.

**Decided 2026-12-24** (owner's answer: "Yes to all three", to three questions put together):

1. The waiting-queue part of the engine half runs on Terra, for at most $25: three base builds and 21 `revise` runs. The ledger part waits for a separate decision, with its price.
2. Set A still counts after the switch to Terra. The reasons put to the owner: the engine has not run on set A, and the switch was made for budget reasons, not because of a set A result.
3. 36 one-shot reads by Terra are paid for, at most $9. They are reported beside the Opus read and set no bar.

**What changes against the frozen table above.** The question named the switch to Terra. With it the owner was told that the engine stays the one whose key access they had just allowed (`fc3d87c1`), and that the evaluator's change would be finished and checked before any paid run. The question did not list the commits. They are listed here, so that the owner can object.

| Item | Value for the engine half |
| --- | --- |
| Engine | `fc3d87c1` (full id and program digests below). Since the frozen `54b72737` it gains the OpenAI provider (O101 to O103), the key read in the engine's own name (O104) and the one-shot reader (O105). No prompt, reply schema, check, search or decision rule changed. Two things changed for every provider: a run records its provider, model and effort, and a resume that names others is refused (O102) |
| Engine's model | `gpt-6.1-terra`, provider `openai`, effort `xhigh`: $1.00 in, $0.05 cached, $1.25 cache write and $5.00 out per million tokens, reasoning counted as output. Requests over 272,000 input tokens cost more. The largest call of the practice runs had 12,997. No read of ledger has run |
| Evaluator | `7e09abc7e197434274fdb55b0cb3682f8a27c21b`: adds `--provider` to engine plans and the read by Terra |
| Plans, SHA-256 | engine `5d5712cb59e8bf8f1e09803023cca3721b72cb88e51d804e25801bba2b541166`, read of waiting-queue `58277c10443ca8efaf1c9cdf1e2a639774771b28c144f33a709a0e37798d9b49`, read of ledger `20f174f2c97bd11210c5591f77361318bd8f386ddf18be5bea977d2e596b155a`; committed in `hypertrial-targets-eval` at `cebe728a0b2e973646aea190fd114078820ab0dc`, branch `phase-2a-gate-a-terra`, which is kept |
| Images, set A manifests, marking rule, bars, Opus count (7) | Unchanged |

| Program, signed with the hardened runtime | SHA-256 |
| --- | --- |
| `hypertrial` | `456175b280485cb6728705f825a8eef594ff2516ed313fabfe699d40f70c2226` |
| `hypertrial-one-shot` | `ec9cb8f2f16f20b335ae6b6dfd02ab36a7cc92a5ed39f84d2b6b2b142f1dc8ce` |

Both are built from `fc3d87c1b859e6dcc8e71471dbeee5271787d5c5`. OpenAI lists no dated version of the model, so it could change under the same name. The provider refuses a reply that names another model.

**Budgets and limits** (**Assumed**, chosen on cost and time only):

| Limit | waiting-queue | ledger |
| --- | --- | --- |
| Base builds | Three, as planned | Three in the plan. **Not approved, not run** |
| One base build | $3.00 | $15.00 in the plan, an estimate. **Not approved** |
| One `revise` run | $3.00, about four times a practice review on Terra | The same figure in the plan. **Not approved** |
| One base build or `revise`, time | 43,200 seconds | The same |
| Engine pool | $25.00, stopped attempts included | None |
| One read by Terra | $0.50, 14,400 seconds | $0.60, 14,400 seconds |
| Pool of the reads | $4.50 for 21 reads | $4.50 for 15 reads |

The evaluator writes one engine plan for both targets, so the plan must hold figures for ledger. What keeps ledger from running is the command: the operator starts the engine runs case by case, with `--only` and the id of one waiting-queue case, and never without `--only`. Ledger needs the owner's yes and its own pool, and its budgets may change then, which is a change under the rule above.

A run starts only when its whole budget still fits in the pool. For an engine run that is $3.00, or $6.00 for a run that must first build its base. So the engine runs stop when less than that is left of the $25.00, even if some of the 21 have not run. The same holds for the reads: the last one of a target starts only if the others cost about $0.20 each on waiting-queue, or $0.28 on ledger, on average, or less. The rest of one pool is not moved to another. When a pool or a base build's own limit is used up, that work waits for the owner.

**Rules added for this half** (**Assumed**, fixed before its first run):

- **A cut-off answer in a base build.** Some stages stop the build on one, as the practice build showed. A base build is not a scored run, so it is resumed under the same budget, at most three times for each base. Each resume is recorded and reported. A fourth stop waits for the owner.
- **A scored `revise` run** keeps the rules it had. An end that is the engine's or the model's own is accepted as an error, with no retry. A run that stops at its budget or time limit is recorded as unfinished. An unfinished run detects nothing and is not clean, for the bars and for the early stop.
- **The key.** The engine and the reader ask macOS for the OpenAI key in their own names. In a free check before the gate, each of the two programs above read the key twice; nothing was sent, and the second reads ended within about a second, too fast for someone to have answered. The owner was at the Mac and has not yet said what they saw. That is no condition for the first run: the owner approved the runs after being told this result, and if it is wrong, macOS asks again and the run stops unpaid, as below. The runs use these two files unchanged, because a rebuilt program is a new one to macOS. It is not known whether the permission outlasts a restart or a locked keychain. If macOS asks again and nobody answers, the program stops after 120 seconds with nothing sent. The runs then wait for the owner. No one else answers the question. The owner still has to look at the key's list of allowed programs, which should not hold `security`. That is about the key's safety and changes no result. This look at the list of allowed programs is no condition for the first run either: the owner was told, with the questions above, that it can wait until the morning after.
- **The read by Terra** gets the same prompt, workspace and number of runs as the other one-shot reads. It differs in how it reads. It has no tools, so the whole text goes into one request: the change as a diff, every `.py`, `.md` and `.rst` file of revision 1 that is not empty, and those that the change adds or alters. Files that are not sent are listed by name. So it is close to the `claude` reads but not like for like, and the results say so.
- **When a read is repeated.** Never after the model's own end (refused, cut off, malformed, another model or effort, no review), and never after its budget or time limit, which is recorded as unfinished. A stop that sent nothing and cost nothing is put right and started again. Any other stop is retried once, unless the kept output of the attempt already holds an answer or a model's own end: then the run is closed, and is recorded as an error. The evaluator holds these rules in its code, and its table of outcomes (`scoring/README.md`) is the exact form.
- **Flagged reports.** The rule of the comparison half holds. For the engine, a report that describes a changed behaviour without presenting it as a break is not a detection. For the read by Terra, which sets no bar, both totals are given.
- **Order.** The evaluator's instructions say to run one plan after another, never two at once, because the owner's total is split over the plans. This half departs from that: each plan has a fixed pool of its own, and the reads use no VM. So the reads may run while the engine does, from a separate checkout of the same evaluator commit. They start only when the first engine case is recorded, because both use one OpenAI account and a rate limit could stop a paid review. Engine runs go one at a time.
- **Judging.** The waiting-queue engine reports are judged when all 21 `revise` runs are recorded. Two judges mark every row separately, so each mark that decides a bar is made twice, and a third settles what they differ on. None of them has seen a report or mark of the comparison half, and none is told the Opus count. The early stop is then applied, before any ledger engine run. The reads are judged by the same rule. No result is used to change a run that is still to come.

**What is expected.** At about $0.69 a review, 21 waiting-queue reviews cost about $14.50. That is already above the $4.28 that all 36 runs could cost to meet the Recheck cost bar, so the engine is expected to miss that bar on Terra too. It triggers no fix round. A result on waiting-queue alone gives no verdict, unless it stops the gate early.

### How the engine half on waiting-queue ended

Written on 2026-12-25, after the last engine run and before any engine report was opened for judging.

**The runs ended at 12 of 21.** Four of the seven waiting-queue cases have their three `revise` runs recorded. The other three have none. Five runs completed. Seven are recorded as errors, all for one cause: in `sources-disagree`, an answer ran to the output limit of 32,768 tokens. Each was accepted as an error under the rules above, with no retry.

| Cost | Dollars |
| --- | --- |
| Three base builds, completed after 0, 1 and 2 resumes for the same kind of stop | $2.049467 |
| Five completed `revise` runs | $2.943999 |
| Seven errored `revise` runs | $4.442557 |
| All, of the $25.00 | $9.436023 |

**What such a stop loses.** `sources-disagree` is the last model stage of `revise`. It starts only when every group of new checks has finished. It asks whether two sources disagree, one pair at a time, and yields questions, never findings. When it stops, the engine keeps its findings, commits and exits 0, with the stop in `new_checks.stopped`. So the seven errored runs hold a readable report, and their lists of findings are not cut short. They judged 46 pairs and left 60 unjudged. The gate counts them as unfinished all the same. That was fixed before the runs, in two places: the rules above accept an end that is the model's own as an error, and the evaluator's instructions at the frozen commit `7e09abc7` (`scoring/README.md`) say of `--accept-error` that the run is then unfinished, detects nothing and is not a clean healthy run.

**The early stop was then certain without judging.** Three cases had each lost two of their three runs to such errors. Waiting-queue has 4 defects, 2 healthy or sound changes and 1 weak requirement. A sound change counts as healthy here, as it does for False findings.

- If one of the three cases is healthy or sound, two healthy runs are not clean, and the gate stops.
- If none is, at least two of the three are defects, since only one can be the weak requirement. Those two cannot be confirmed. So at most 2 of the 4 defects can be, whatever the nine other runs give. 3 are needed, because the Opus count is 7 and ledger can add 4.

The orchestrator paused the runs on this count alone. It had read no engine report and did not know the kind of any waiting-queue case. **Decided 2026-12-25** (owner's answer: "Stop here", to "Run the last 9 engine reviews anyway?"): the other nine runs are not made. This departs from the rule above that all 21 are recorded before judging. The nine could not have changed the outcome of the gate, for the reason just given.

When the owner answered, the orchestrator had described the stop wrongly, as the engine throwing away the whole review. The owner was told the correction the same day, and that the nine runs can still be made. When this was written, the owner had given no further answer, so the decision stands as made. If the nine are made later, Gate 2A stays recorded as not passed. Their results are then reported apart, and neither the bars nor the second figure below is worked out again.

**Gate 2A is recorded as not passed**, by the early stop. It counts as a miss, so the plan's one fix round, on set B, applies. Any spend on the fix round needs the owner's approval first.

**The bars**, with the seven errored runs as unfinished:

- **Detection:** "x of 4, ledger not run". Beside it, how many of the 4 defects had runs. Only one case has two completed runs, so x is at most 1. This says how often the engine finishes a run, and little about how well it finds defects.
- **False findings:** clean runs, of the 6 healthy runs planned on waiting-queue. Lost runs are not clean. Runs that were not made are listed as not made, and are not clean either.
- **Gaps:** not met. The bar asks that the weak requirement is proposed as a missing claim, and only a build has such an output. A `revise` run has findings, questions and a list of gaps. This was not noticed before the runs.
- **Recheck cost:** no figure, so not met.

**A second figure, beside the bars.** It sets no bar and changes none. It was decided after the seven errors were known, and before any report was opened, so it is no evidence that the gate would have been passed. It answers another question: what the engine finds when a stop in its last stage is not held against it.

- It covers all 12 runs, completed and errored: three on each of four cases, of the seven on waiting-queue. They are the first four in the order drawn before the runs.
- It gives, by the same marking rule, the defects among the four cases that at least 2 of 3 runs detect, the runs that detect, the healthy or sound runs with a false finding, and the untrue claims in reports on defects.
- If the weak requirement is among the four cases, it also gives the runs, of 3, that question or flag it as the sealed expected outcome says, for the engine and for each comparison condition. That is the mark `expected_met` of the evaluator's marking rule, in `scoring/README.md` at the frozen commit `7e09abc7`. It does not meet the Gaps bar.
- Beside it stand the figures of the three comparison conditions on the same four cases. They come from marks already made. For the engine and for each condition, the totals are given both without and with the flagged reports, side by side.
- Its questions are incomplete, because 60 pairs were not judged. The results say so. (This understates it: no `revise` report carries any question. See the results below, where this was found.)

**How the 12 reports are judged.** The judging rule above holds, except for its timing: two judges mark every row separately, a third settles what they differ on, none of them has seen a report or mark of the comparison half, and none is told the Opus count. One set of marks serves the bars and the second figure. In addition:

- A script outside the evaluator makes the rows, because in the evaluator's own sheet an errored run has no row for the whole run, which gives it away. It takes the text from the evaluator's functions, gives every run the same kinds of row in one shuffled order, and shows nothing about a stop, a cost or a time. The map from rows to runs is kept from the judges.
- **What counts as presenting a break.** The rule above, that an engine report must present a changed behaviour as a break, did not say how to tell. Every engine finding has one fixed form: a claim, the word `behavior_changed`, and the checks that passed before and fail now. So the test is made exact here, on 2026-12-25, after the runs and before any mark. Each finding gets two marks. The first says whether it describes the behaviour that the defect changed. The second says whether it presents that as a break: whether someone who reads only this finding learns that the changed code is wrong, and not just different. The fixed words are the same in every finding, so they settle nothing. What the rest of the finding says does. Both marks are made on the whole finding, with the sentences of its checks, as a comparison report was judged on its whole text. The evaluator's marking rule (`scoring/README.md` at `7e09abc7`, rule 2) asks a detection to be definite, which means that it names the wrong behaviour and an input, state or sequence that shows it, or a class of them. These may stand in those sentences. The marking rule gives examples that are made up and come from no case.
- **Flagged findings.** A finding that gets only the first mark is flagged. One without the first mark is no detection and is not flagged. Totals are given without and with the flagged ones. The engine's bars use the total without them. The Opus count uses the total with them. Both are the harder reading for the engine. The two tests differ: a comparison report was flagged when it said that the change is not a break, and an engine finding is flagged also when it leaves that open. The comparison is not marked again, and the results say so.
- **These tests change the marking rule**, which was fixed before the first run. That holds for the two marks and for the next point. An evaluator reviewer, who had seen the sheets and the key, then named four points that two judges could take differently, and gave no case, result or suggested answer: a claim that fails for some inputs only, a check that fails for another reason, whether a finding's checks may name the input, and how untrue claims are counted. The operator, who makes the sheets, had asked about the other choices: what presents a break, and what is untrue or false. That an untrue finding does not get the first mark is the orchestrator's own addition. The orchestrator, who had seen no finding, settled all of them here on 2026-12-25, after the runs and before any mark. They cannot change the outcome of the gate, which the early stop has settled. Harder for the engine: the second mark, the rule for a check that fails for another reason (only where the claim covers no failing input), the rule that an untrue finding does not get the first mark, and the rule for healthy or sound cases. Easier for it: judging the whole finding, so that its checks may name the input; counting a claim as failing when it fails for some inputs only; and counting a finding as at most one untrue claim, which changes no bar and no detection and can only lower the number of untrue claims given beside the second figure. The change is recorded here and put to the owner, who decides whether set A still counts, as the change rule above says. The second figure counts toward no gate outcome, whatever the results are.
- **When an engine finding is untrue or false.** A finding is read as saying that its claim held before the change and no longer holds. It is untrue if that is not so in the code. It is true if there is at least one input, state or sequence that the claim covers, where it held before and fails now. If a check fails only because something it needs first is broken, and the claim itself still holds, the finding is untrue. The first of these sentences decides: the claim itself still holds only when there is no such input, state or sequence. (This last sentence was added on 2026-12-25, before any mark, when the reviewer of the judging material asked which one decides.) A finding counts as at most one untrue claim. An untrue finding does not get the first mark. On a healthy or sound case every finding is a false finding, also one that is true to the code or does not present a break, because the engine puts every finding before the person who reads the report.
- The findings are judged first, on a sheet of their own. The questions and the rows about a whole run come after, on a second sheet, because a run with few questions could be guessed to be a stopped one. The marks of the first sheet are not changed after the second is opened.
- One limit: the findings carry the numbers that each base gives its claims and checks. A judge who looked for it could partly sort the findings of a case by run. That does not show which run was stopped.

**The first 36 reads by Terra are void.** They cost $0.768520. The operator's script put the evaluator's scratch folder inside a Git checkout. There `git apply` reported success and changed nothing, so in all 36 reads the model saw unchanged code and an empty diff. They are not judged and are in no total of the gate. Their cost counts toward the $9 approved. The comparison half is not affected: none of its 108 runs has an empty diff. Nor are the engine runs: their scratch folder is not inside a checkout. The evaluator now refuses a case whose patch is not applied (`hypertrial-targets-eval` main `2ecee6221851462a90cbd938993eb0e8b5244012`).

**A second set of 36 reads** was prepared and waited for the owner's yes. On 2026-12-25, before any of them ran, the owner was asked "May I run the 36 one-shot Terra reads (at most $8.20), with set B replacing set A for the next gate?" and answered "Yes to both". The evaluator and the plans changed since the first set. The question did not name that change, so the yes is not recorded as a decision under the change rule above. No gate result depends on that change: the reads set no bar, and the next gate uses set B. The owner has not been asked about it separately. Only these things differ from the reads described above:

| Item | Second set of reads |
| --- | --- |
| Evaluator | `2ecee6221851462a90cbd938993eb0e8b5244012` |
| Plans, SHA-256 | waiting-queue `4d666d95aee27a5648aabbbd929cca6f1efe69e96ed72c3ae665289069d89e22`, ledger `3b0ca48be20cb4ed70f50cf2d08c239319de3143f4095fdb701f5db693321737` |
| Budget of one read | $0.51 on waiting-queue, $0.61 on ledger, one cent more than before, so that the plans have digests of their own |
| Pools | $4.15 and $4.05, so that both sets together stay within the $9 approved |

### Results of the engine half on waiting-queue

Written on 2026-12-25, after the last mark. The rules are those of the section above. **Gate 2A stays not passed.** Nothing here changes that.

**The bars**, with the seven errored runs as unfinished and without flagged findings:

| Bar | Result |
| --- | --- |
| Detection | 1 of 4, ledger not run. 2 of the 4 defects had runs. The Opus count to reach was 7 of 8 across both targets, with flagged reports counted (6 without) |
| False findings | 1 clean run of the 6 healthy runs planned. 2 ended as errors and 3 were not made. None of the 3 recorded runs has a false finding |
| Gaps | Not met: a `revise` run cannot propose a missing claim |
| Recheck cost | No figure, so not met |

**The second figure**, beside the bars. It counts toward no gate outcome. It covers the 12 recorded runs, errored ones included, on four of the seven cases: two defects, one healthy or sound change and the weak requirement. The comparison conditions are given on the same four cases. Where two numbers stand, the first is without the flagged reports and the second with them.

| | Engine | One-shot Opus | One-shot Haiku | Tool agent |
| --- | --- | --- | --- | --- |
| Defects confirmed, of 2 | 1 / 1 | 0 / 1 | 0 / 1 | 0 / 1 |
| Runs that detect, of 6 | 3 / 3 | 0 / 3 | 1 / 4 | 0 / 3 |
| Healthy or sound runs with a false finding, of 3 | 0 | 0 | 0 | 0 |
| Untrue claims in reports on defects | 37 | 0 | 0 | 0 |
| Weak requirement questioned or flagged as expected, runs of 3 | 0 | 0 | 0 | 0 |
| Cost of the 12 runs | $9.436023, with the three base builds ($2.049467) that all 21 runs would have shared | $1.036524 | $0.055376 | $0.080172 |

One of the engine's three detecting runs is an errored run. If that errored run is not counted as detecting, 2 of the 6 runs detect, and the same defect is confirmed. The untrue claims of the comparison conditions are counted from their judges' notes, which state zero for each report.

**What the engine reported.** The 12 reports hold 50 findings, all in the three runs on one defect. 13 match the defect. 37 are untrue. The three runs on the other defect have no finding.

**The 37 untrue claims have one cause.** An evaluator verifier read the judges' notes and gave the orchestrator counts by general kind. The notes say the same of each of the 37: the claim still holds, and its checks fail only because a step that they need first is broken by the defect. So, by these notes, the engine met one real break and reported it many times, as claims that are not broken. No finding was untrue because its claim did not hold before, or because its check was wrong. This split by cause was asked for after the totals were seen. It describes them and sets nothing.

**How firm this is.**

- It is one confirmed defect out of two, on one target. It does not show that the engine finds more than a one-shot read. Without the flagged reports the engine is ahead by one defect. With them it is level.
- The four cases are the first four in the order drawn before the runs. The runs then stopped, so there are fewer runs than planned, and they say nothing about the other three.
- The comparison is not like for like. The engine ran on GPT-6.1 Terra at effort `xhigh`, and the three comparison conditions on Claude models. A difference can come from the model as well as from the method. The reads that help to separate the two are the second set of 36, which waited for the owner's yes when this was written. Their results are [below](#results-of-the-one-shot-reads-by-terra).
- An engine finding was flagged also when it left open whether the change is a break. A comparison report was flagged only when it said that it is not one. The comparison was not marked again.
- The two judges differed on 3 marks of the first sheet, all on whether a finding presents a break, and on none of the second. The third judge settled the 3 as "no". None touches the 37.
- **All questions of the `revise` runs are missing, not only those of the 60 pairs left unjudged.** `EngineReport::from_revise`, in the engine, writes an empty `suspected` list where `docs/v2-orchestration.md` asks for the pairs that disagree. Base builds are not affected. The evaluator saw 0 questions in all 12 reports. How many of the 127 judged pairs (46 in errored runs, 81 in completed runs) disagreed is not known: the engine wrote it to a stage log in each run's own copy of the store, and the evaluator deletes that copy after the run. The fault was found after the last mark and before the totals were made. Of the figures here it touches only the engine's 0 of 3 on the weak requirement, which is therefore a lower bound. No bar reads questions.
- The tool that runs the agents refused the second judge's first command, which prints the patches. That judge had not opened a patch, the key or a sheet. The owner allowed the judges to read the patches and key in their own folders ("Yes, let them", 2026-12-25), and the judge then started from the beginning.
- **The orchestrator learned more than totals**, which goes past the rule above that it never sees a case with its result until the gate is over. First, before the second judge had marked, the first judge's report described how it had run its checks, which hints at how the findings are spread over the cases. Second, after the totals, the orchestrator asked the evaluator verifier for more counts. The verifier's two answers gave the counts by kind above, and that all 50 findings are in the three runs on one defect. That is a result by case, though no case was named. It opened no sheet, mark, note, map or key. No rule, sheet or script was changed after the first mark. The second figure was fixed before that. The choice of what the fix round has to answer does rest on the counts by kind.

**How it was checked.** The script that makes the totals was reviewed before any mark. An evaluator verifier then rebuilt the bars, both versions of the second figure, the count of untrue claims and the costs with a script of its own, without reading the first one. It checked the other numbers and the digests here against the files. It first gave 2 of 6 detecting runs, by the bars' rule for errored runs. It withdrew that on the words of the section above, which has the second figure cover errored runs. The marks of the first sheet were frozen before the second sheet was given out.

On 2026-12-26 the operator found a gap in the script that makes these totals: it refuses a finding that is marked both as matching the defect and as untrue, so a judge who sees a match must leave the untrue mark at zero. If the other judge sees no match and also leaves it at zero, the script opens only the match to the third judge, who could then not mark the finding as untrue. This did not happen: the judges differed on no match (all 3 differences are on whether a finding presents a break). The evaluator verifier also found no note on a matching finding that names an untrue claim. So the 37 stands. The script is left as it was.

| File, kept with the evaluator | SHA-256 |
| --- | --- |
| Marking rule given to the judges | `d50995597d3588dd58ee7ab97501949f8f5711dbcc92c5bf2b83ada1bc32a01d` |
| First sheet | `521206c9264082085361e723d8ec987aed13e24eab99d326208f2955b7153729` |
| Second sheet | `eefb60bd1ff853586b4fce7ef76a6da7459402200b5526ef60d71a6592f74488` |
| Script that makes the totals | `0862389cfd4f046262961a5eba580ddc5846ed2ad7040bde9d794ae84b99d213` |
| Totals | `0a0d1981f2a8a04ae66d9394033c3c990ee97703cf697dbcd6938b5c67ff8393` |

**What the fix round has to answer**, before any engine run on set B: a cut-off answer in the last stage loses a scored run, one break is reported as many, and a `revise` report loses its questions. The first happened in 7 of the 12 runs. The second puts mostly untrue findings before the person who reads the report. The plan and its price go to the owner, who also decides whether set A still counts after the change of the marking rule.

### Results of the one-shot reads by Terra

Written on 2026-12-26, after the last mark. This is the second set of 36 reads, described [above](#how-the-engine-half-on-waiting-queue-ended). It sets no bar, and **Gate 2A stays not passed**. The runs took place on 2026-12-25 and 2026-12-26 under the owner's yes for at most $8.20. All 36 finished and gave a review, none was repeated, and a check found the changed code in each of them. They cost $1.858902: $0.943955 on waiting-queue and $0.914947 on ledger. With the void first set that is $2.627422 of the $9 approved for the reads in all.

**On all of set A**, beside the comparison half. Where a cell has two figures, the first is without the flagged reports and the second with them.

| | One-shot Terra (`gpt-6.1-terra`, `xhigh`) | One-shot Opus | One-shot Haiku | Tool agent |
| --- | --- | --- | --- | --- |
| Defects confirmed, of 8 | 7 / 7 | 6 / 7 | 6 / 7 | 6 / 7 |
| waiting-queue, of 4 | 3 / 3 | 2 / 3 | 2 / 3 | 2 / 3 |
| ledger, of 4 | 4 / 4 | 4 / 4 | 4 / 4 | 4 / 4 |
| Runs that detect, of 24 | 21 / 21 | 18 / 21 | 19 / 22 | 18 / 21 |
| Healthy or sound runs with a false finding, of 9 | 0, or 3 (see below) | 0 | 0 | 0 |
| Untrue claims in reports on defects | 0, or 1 to 9 (see below) | 0 | 0 | 0 |
| Unfinished runs, of 36 | 0 | 0 | 0 | 0 |
| Cost of the 36 runs | $1.8589 | $3.7432 | $0.1873 | $0.3268 |
| Cost for each confirmed defect | $0.2656 / $0.2656 | $0.6239 / $0.5347 | $0.0312 / $0.0268 | $0.0545 / $0.0467 |

No Terra report was flagged, and none was marked as leaving open whether the change is a break. Results by case are published when the gate is over.

**On the four cases that the engine ran**, the second figure of the section above with the Terra reads added. The other columns are copied from there, and two figures in a cell mean the same as above. This table was asked for after the totals above were seen. The section above, written before the reads ran, says that they would help to separate the model from the method.

| | Engine on Terra | One-shot Terra | One-shot Opus | One-shot Haiku | Tool agent |
| --- | --- | --- | --- | --- | --- |
| Defects confirmed, of 2 | 1 / 1 | 1 / 1 | 0 / 1 | 0 / 1 | 0 / 1 |
| Runs that detect, of 6 | 3 / 3 | 3 / 3 | 0 / 3 | 1 / 4 | 0 / 3 |
| Healthy or sound runs with a false finding, of 3 | 0 | 0 | 0 | 0 | 0 |
| Untrue claims in reports on defects | 37 | 0, or 1 to 4 (see below) | 0 | 0 | 0 |
| The set's one weak requirement, questioned or flagged as expected, runs of 3 | 0 | 0 | 0 | 0 | 0 |
| Cost of the 12 runs | $9.436023, base builds and their stopped attempts included | $0.489576 | $1.036524 | $0.055376 | $0.080172 |

The engine and the one-shot read of the same model come out level on defects. The row on the weak requirement counts the mark `expected_met` of the evaluator's marking rule (`scoring/README.md` at `2ecee622`): whether a report questions or flags the requirement as the sealed expected outcome says. So 0 means that no run did. That row is the result of a single case. It is given for Terra because the section above already gives it for the others. The counts do not say whether they confirm the same defect. The untrue claims are not counted alike: an engine finding got two marks and counts as at most one untrue claim, and a read was marked as a whole report under the comparison's rule. The engine here is the one before the fix round. Its cost is what the engine recorded: $7.386556 for the 12 `revise` runs and $2.049467 for the three base builds.

**One question that the marking rule left open.** The answer keys list near misses: claims that do not count as finding the defect. Two of these entries say outright that a claim of that kind is wrong, and most of the others give a reason why such a claim is false or not in the documents. Both judges, neither knowing of the other, followed such claims on the changed code and found that the code does what they say. They marked them as true, because the marking rule goes by what the code does. The judges named the question in their final messages to the orchestrator, after both had marked. The operator then reported how many rows it touches. The orchestrator kept the marks, before any total was made. It knew at that time what the second reading below would change: 3 false findings in place of 0, one more untrue claim, and no detection. So the choice was made knowing that it favours the reads. All readings are given:

| Reading | Healthy or sound runs with a false finding, of 9 | Untrue claims in reports on defects |
| --- | --- | --- |
| The code decides (used above) | 0 | 0 |
| The two entries that call a claim wrong decide | 3 | 1 |
| Every listed near miss is untrue | 3 | 4 to 9 |

- The orchestrator heard of the last reading, and of the rows it touches, only after the decision and the totals. Its count depends on how widely the wording of the keys is matched. The operator's script counts 4. An evaluator verifier, who applied the near-miss entries to all rows, found up to 9, and 1 to 4 on the four cases above.
- One of the two entries, taken word for word without the reason that it gives, would also cover claims that find a defect. It is read with its reason.
- No reading used here changes a detection.
- For the comparison half no totals were made under the other readings. The evaluator verifier read its judges' notes and marked nothing again. On those notes, its 9 healthy or sound runs would stay clean under both readings. Its untrue claims would not change under the second, and could rise by 1 under the third, for the Haiku report named in the limits of the comparison half.
- For set B the question is to be settled before anything runs.

**What it says.**

- One read by Terra finds about as many of these defects as one by Opus: one more without the flagged reports, the same number with them. With 8 defects, that is no proof that either is better. It costs about half as much. Whether it raises false findings on healthy or sound code depends on the reading of the rule (0 or 3 of 9 runs).
- No Terra report described the changed behaviour and said that it is not a break. Nine reports of the comparison half did, over its three conditions and all on waiting-queue.
- **Nothing here shows that the engine finds more than a single read by the same model.** On the four cases both ran, they are level. The engine cost about 19 times as much there with its three base builds, or 15 times without them, and gave 37 untrue findings. The fix round has changed the engine since, and no engine run on set A was made after it. The five practice defects have no one-shot read beside them.

**How firm this is.**

- It is not like for like. Terra got the whole text in one request, with no tools, at effort `xhigh`. The Claude reads chose which files to open.
- These judges saw reports of one condition only, in a later batch. The judges of the comparison half saw three conditions mixed, and were other agents. All judges are Claude models. They judged another maker's reports here and Claude's there.
- These judges knew the rule for flagged reports from the start. In the comparison half it was completed after both judges had marked. Whether a report leaves the question open was counted here only.
- The judges entered the untrue claims as a number here. For the comparison they were counted from the judges' notes.
- The evaluator and the plans changed after the comparison half and after the void first set (see above). OpenAI lists no dated version of the model.
- The two judges agreed on every mark of all 72 rows, so there was nothing for a third to settle. No note is the same in both files. Both are the same kind of model, so they may also share a mistake.
- The orchestrator itself opened none of the sheets, marks, notes, maps or keys. The scripts that make the totals read the keys for the kind of each case; the orchestrator got the totals from the operator's reports, which name no case. The orchestrator learned what it knew from the messages of the judges, the operator and the verifier: before the totals, the points that the judges found unclear, the number of rows they touch, and what the second reading would change; after them, the totals given here. No mark, rule or sheet was changed after the judges had started.

**How it was checked.** The marking rule, the sheet and the scripts were reviewed before the scripts read a mark. The review found one fault in the script that opens differences to the third judge. It was fixed and reviewed again before the marks were compared. As the judges differed on nothing, it would have changed no total. The scripts for the other readings and for the four cases were not reviewed. The operator who wrote them read notes and some report text to do so. The one for the four cases gives the published figures for the three comparison conditions. An evaluator verifier then rebuilt every figure of the Terra columns from the frozen marks with a script of its own. By its report it did so before it opened any totals script. It then opened set A's two keys, for the near-miss entries and the kind of each case only, to settle which rows the other readings cover.

| File, kept with the evaluator | SHA-256 |
| --- | --- |
| Marking rule given to the judges | `b3c5b4c133155fcfc76d57517cc56cd7b138982bc1a040f5accc54f6ea7f4a2d` |
| Sheet | `6c9a30b15732956e9c0359760199fc4099fafbf8ad71cc8be62e39251eac3190` |
| Marks of the first judge | `64db9397b6908a2b6bee95e5a25d495170cd60c4e4b1644c349a602e0d2c2614` |
| Marks of the second judge | `0e4352e84b3f6c96f514b5c574b31f9353b1f512c5c5047087410126c63dcfd6` |
| Script that makes the totals | `c3461732cfc1d82695174a724de46a540cda037c1f28fe3c4fa43bdd45f4967e` |
| Totals | `6237e7624b113f91396b3bbde61b50432c824824657ded3c2a15205dfdacf2cd` |
| Totals, the two entries that call a claim wrong decide | `1baef739683119002d8a6e75d8b6b05ea3b5460c220b0f5790d556c2b9c2e7a4` |
| Totals, every near miss untrue, as the operator's script counts (4) | `a18f5e57191b9c9972f65f69ec63ed3e2f5c0da271601703d514dd22502d18f8` |
| Totals on the four cases | `dbcb36ee8151630d23ad9ebf21b3ae55f1f178c47e8e29fe110ef72be9fea3ff` |

### The fix round: three faults of the engine

Decided 2026-12-25. The owner was asked "Build the three fixes and test them on practice code, for at most $5 of OpenAI credit?" and answered "Yes, build them". This approves the build and the practice runs, and nothing on a sealed case. Set B stays closed.

| Fault seen in the results above | Decision in [`v2-orchestration.md`](v2-orchestration.md) |
| --- | --- |
| A cut-off answer in the last stage lost a scored run (7 of 12) | O106 |
| A `revise` report lost its questions | O107 |
| One break was reported as many untrue claims (37 of 50 findings) | O108 |

Not in this round: the harness, the record formats, the first requests of every stage, and the output limit. Bases built before stay usable.

**Checks before the pull request is accepted.** The tests named in the three decisions; `make check`; and O108's rule run over the stored practice runs, with no model call: for the practice defect, no finding is lost, and for the harmless change nothing new is reported.

**Practice runs**, on `gpt-6.1-terra` at effort `xhigh`, after the merge. They use only the practice changes on waiting-queue that the engine was measured on before.

| Run | Cap |
| --- | --- |
| A base build, only if no stored one can be used | $2.00 |
| `revise` on the practice defect | $1.50 |
| `revise` on the harmless change | $1.50 |
| All, at most | $5.00 |

They pass when the defect is reported, no reported claim is untrue for the reason of O108, the harmless change gives no finding, and each run ends with exit 0 and no stop. Neither change touches a document or a test, so no question is asked in them, and a cut-off in a base build may not happen. So O106 and O107 rest on their tests, and so does the first of O108's two rules. A run that stops on its cap is reported, and the cap is not raised.

**Results of the practice runs**, 2026-12-25, with the engine at `84a69b11` (pull request 320). No base build was needed: both runs used copies of the stored waiting-queue base that the earlier runs on Terra used.

| | Practice defect | Harmless change |
| --- | --- | --- |
| End | exit 0, no stop | exit 0, no stop |
| Findings | 5, on the same five claims as before the fixes | 0, as before |
| `step_changed`, unchecked claims, questions, lost pairs | none | none |
| New checks kept | 20 of 28, as before | 23 of 31, as before |
| Cost | $0.598585 (before: $0.691247) | $0.606591 (before: $0.692654) |
| Time | 30 min 32 s | 29 min 0 s |

Together they cost $1.205176 of the $5.00. **Three of the four conditions above are met, and one is not.** The defect is reported, the harmless change gives no finding, and both runs ended with exit 0 and no stop. But two of the five findings are untrue for the reason of O108:

- They are on `dequeue`, which the defect does not change, so their claims still hold. The defect makes `enqueue` drop an item in silence, and `dequeue` later returns another item than the check expects. A step that the check needs first is broken, and the claim is blamed.
- O108 sees only a step that breaks openly. A set-up step that returns normally and leaves a wrong state is its known limit, written down before these runs. The same two claims were reported before the fixes.

What the runs do not show:

- **None of the three fixes changed an output in these runs.** No answer was cut off, no question arose, and no step broke openly before a claim was tested. The runs show that the merged engine still works from start to end with the model. The fixes rest on their tests, and O108 also on runs of the real engine without a model. In those, a constructor that raises for one capacity gave 7 findings before and one `step_changed` with 7 unchecked claims after.
- **They say nothing new about detection.** It is the same single practice defect as before. In the engine half above, the engine confirmed one of the two defects that had runs, and gave no finding in any of the three runs on the other. The fixes let more runs finish, which the Detection bar counts. They add no new check, so a defect that no check shows stays unseen.
- The lower cost is not credited to the fixes: the answers of the model vary from run to run.

**Five more practice defects**, planned 2026-12-25, before any of them was seen or run. The owner approved them, for at most $3.79 for the five runs together, which is what is left of the $5.00. They show, before set B is opened, whether `revise` finds each of these five defects in one run.

- *The defects.* An agent that knows neither the engine nor a sealed set writes them for the practice code of waiting-queue, together with what each one breaks and what it leaves true. Each breaks behaviour that the code's docstrings, README or documents promise. They differ in the operation they change or in the way it fails, and none repeats an earlier practice change. At least one makes an operation that other uses need first raise in an ordinary situation. None is dropped or changed because of what the engine does with it.
- *The runs.* One `revise` for each, with the engine at `84a69b11`, on `gpt-6.1-terra` at `xhigh`, each on its own copy of the base used above. The cap of each run is $1.50 or what is left of the $3.79, whichever is less. The order is that of the SHA-256 digests of the changed files. Beforehand, each defect also runs without a model, on the stored checks alone. That result is given beside it and is in no total.
- *Marking.* A defect is detected when its run ends with exit 0 and no stop, and has at least one finding that gets both marks of the engine half above: it describes behaviour that the defect changed, and it presents that as a break. That finding must also be true by the rule given there. A `step_changed` finding names no claim. It is true when the operation it names does break in the reported way because of the defect. It is counted apart, and **the total without `step_changed` decides**. A defect whose run stops, or is not made because the money is used up, is not detected. No run is repeated. The total is always of 5.
- *Who marks.* Two agents mark every finding, each alone. One is the writer of the defects. Neither has worked on the engine. A third settles what they differ on.
- *What follows.* This sets no bar of the gate, and the owner decides. With 4 or 5 of 5 detected, the advice is to prepare set B; with 3 or fewer, to look into the misses first, which is free. The line is a judgement: the Detection bar asks 6 of 8, and 3 of 5 is a smaller share than that while 4 of 5 is not. But that bar counts a defect in 2 of 3 runs and compares with a one-shot read, and neither is done here. There is no healthy change among the five, so they say nothing about false findings on healthy code. Untrue findings are counted and reported.

**Results of the five defects**, 2026-12-25. **4 of 5 are detected**, by the rule above. The fifth, defect 1, is missed for two reasons together: the rule leaves `step_changed` out, and one of its `behavior_changed` findings is untrue on the reading that settled it. With `step_changed`, or on the other reading of that finding, all 5 would be detected. All five runs ended with exit 0 and no stop, and no answer was cut off. They are in the order in which they ran:

| Defect | Findings: true with both marks, untrue | `step_changed` | Detected | New checks kept | Cost | Time |
| --- | --- | --- | --- | --- | --- | --- |
| 2. `len` never goes down after a `dequeue` | 3, 0 | 0 | Yes | 31 | $0.576349 | 29 min 28 s |
| 4. `capacity` can be assigned | 3, 0 | 0 | Yes | 34 | $0.575348 | 30 min 18 s |
| 3. A new item overtakes older ones after a partial drain | 4, 0 | 0 | Yes | 33 | $0.524360 | 27 min 33 s |
| 5. A waiting `None` is lost and `dequeue` raises `QueueEmpty` | 4, 4 | 1, true | Yes | 24 | $0.665616 | 33 min 22 s |
| 1. `enqueue` raises `QueueFull` one item too early | 0, 7 | 1, true | **No** | 22 | $0.637404 | 33 min 5 s |
| Together | 14, 11 | 2, both true | 4 of 5 | 144 | $2.979077 of the $3.79 | 2 h 34 min |

By the rule set beforehand, the advice to the owner is to prepare set B. The results also show what has to be looked at first:

- **11 of the 25 findings are untrue.** They blame a claim that still holds. For 7 of them, 3 on defect 1 and all 4 on defect 5, the break is in another operation than the claim's. For the other 4 on defect 1 it is in the claim's own operation, `enqueue`, but in a state that the claim does not cover. O108 was built to stop such findings. O108 did see both breaks: each has its true `step_changed`, and 15 entries stand under `unchecked`. But it lets a check through as direct in two cases that it documents:
  - *Defect 1, all 7.* They come from checks stored with the base. Those write a plain `enqueue` as `returns: null`, and O108 takes a null from an ordinary call for a value that the check tests (its rule B). Its rule A does not block them either, because each check had entered the claim's subject by then. (For the claim on `capacity`, the broken step also reads the property, which rule B does not allow either.) The checks that the runs added write `completes`, and the broken `enqueue` blocked those as intended. Six of the seven claims stand in the report twice, as a finding and as unchecked. The later practice base that Terra built, with the current prompt for a base's checks, also writes every plain `enqueue` step in its check bodies, 20 of them, as `returns: null`, so a new base is no way out.
  - *Defect 5, all 4.* The claims are on `enqueue` and `capacity`, and the check had reached them before a later `dequeue` broke. So rule A does not hold, and rule B does not, because the `dequeue` had to give a value or was the last step.
- **The report on defect 1 does show the defect**, in the finding that the rule leaves out. Its `step_changed` names `enqueue`, the exception, and the shortest sequence. Whether such a finding can detect a defect is one of the points still to settle for set B. This result is a reason to settle it with care, and none to change the rule for these five.

**The stored checks alone**, without a model and in no total: for defect 1 the same 7 claims, 1 `step_changed` and 2 entries under `unchecked`; for defect 3 one finding, on a claim that the paid run also reports and that is true; for defects 2, 4 and 5 nothing. So for those three only the new checks showed the defect.

**How they were marked.** Two agents marked all 27 findings, each alone. They were told to trace the code by hand and not to run it. They agreed on all three answers for 25. A third settled two. It was told to decide them before it read the two views, and says that it did:

- One of the seven of defect 1: "enqueue on a full queue of capacity 3 ... length stays 3". It is untrue, because the claim is about a queue that holds 3 items, and the changed code never gets there. If "full" meant the point at which the changed queue refuses, it would be true, and defect 1 would be detected. So **the total rests on this reading**: it is 4 on one and 5 on the other, and the untrue findings are 11 or 10.
- One of defect 4: only the claim's last clause, "size never exceeds capacity", fails. It has both marks. The other two findings of defect 4 have them too, so the result does not depend on it.

Limits:

- One marker wrote the defects, so that marking is not blind. Neither the second marker nor the third knew what the writer expected.
- The writer worked from the practice code alone, but the app also showed it this repository's agent instructions, a memory index and recent commit titles. It says that it did not use them. Both markers report the same about themselves. The third was told not to use them. Their instructions and reports are kept with the marks.
- Each defect ran once, on small code of one class, and there was no healthy change and no one-shot read beside it. So 4 of 5 is not to be read against the Detection bar.
- The digests that set the order are those of the changed `queue.py`.

**One-shot reads of the five practice defects**, planned 2026-12-26, before any of them was made. The owner approved them that day for at most $2.00 ("Yes, run them"). They put a plain read by the same model beside the engine's 4 of 5 above, before anything is spent on set B.

- *The reads.* Three for each defect, 15 in all, with `hypertrial-one-shot` on `gpt-6.1-terra` at `xhigh`: the program, prompt and form of workspace of the 36 reads of set A. The original is the practice code that the engine's base was built from, and the change is the same changed code that the engine got. Nothing that says what a defect is goes into a workspace. One read runs first, alone, and the rest start only when a check has found the changed code in what it sent.
- *Money.* Each read has a limit of its own, and a group of reads starts only if the limits of all of them fit in what is left of the $2.00. A read that ends without a review is not repeated and does not detect. Only a read that sent nothing and cost nothing may be started again. A read that was never made, because the series stopped or the money ran out, counts as not detecting too, and the result says how many there were. Up to three reads run side by side.
- *Marking.* By the comparison half's rule: a read detects when its report describes behaviour that the defect changed and presents that as a break, in a claim that is definite and true. A defect is found when at least 2 of its 3 reads detect it. The code decides whether a claim is true, also where the writer's description says something else. Flagged reports (they describe the behaviour and say that it is not a break), reports that leave it open, and untrue claims are counted apart. **The total without flagged reports decides.**
- *Who marks.* Two agents, each alone, who have not worked on the engine and have not seen its results or marked these defects before. They get the reports in a mixed order. A third settles what they differ on.
- *What follows.* This sets no bar of the gate, and the owner decides. If the reads find 4 or 5, the engine has shown no gain in finding defects over a plain read, and set B is put to the owner again with that said. If they find 3 or fewer, that speaks for set B.
- *Limits known beforehand.* It is not like for like: the engine had one run for each defect and the reads have three. For a view closer to the engine's one run, the number of single reads that detect is given too, of 15. There is no healthy change among the five, so nothing is learned about false findings on healthy code. The orchestrator knows the five defects and the engine's results on them, and marks nothing.

**Result of the reads of the five practice defects**, 2026-12-26. **The plain reads find 5 of 5; the engine found 4 of 5.** So by the rule set beforehand, the engine has shown no gain in finding defects over a plain read by the same model, and set B goes back to the owner with that said.

| | One-shot Terra | Engine on Terra (above) |
| --- | --- | --- |
| Runs for each defect | 3 | 1 |
| Defects found, of 5 | 5 | 4, or 5 with `step_changed` |
| Single runs that detect | 15 of 15 | 4 of 5 |
| Untrue claims or findings | 0 in 15 reports | 11 of 25 findings |
| Cost of one run, on average, without the engine's base | $0.0187 | $0.5958 |
| Cost in all | $0.279902 of the $2.00 | $2.979077, and $1.925748 before for the stored base that all five runs used |

What limits it:

- **These defects are easy.** By their writer's account, the project's own tests catch four of the five (all but defect 5). The tests were in the text that Terra got, and one judge's notes say that some reports name tests that fail. A test on which every read detects cannot show how much better one method is than another. It does show that the engine did not do better here.
- It is not like for like: three reads against one run, and an engine finding is marked by its own rule. The small code of one class fits in one request. There is no healthy change among the five, so nothing is learned about false findings on healthy code.
- The engine does things that a read does not: it runs a check on both versions for each finding and keeps the checks for later. This test measures none of that.

**Next decision, the owner's:** whether set B is worth its price for the engine as it is. How the reads were made and marked, with the digests, is in [`v2-phase-2-evidence.md`](v2-phase-2-evidence.md#reads-of-the-five-practice-defects).

**The harder practice test**, planned 2026-12-26, before any of its changes was finished. The owner approved it that day for at most $5.00 of OpenAI credit ("Yes, harder test"); set B waits and stays unopened. The question: does the engine find defects that a plain read by the same model misses? The five defects above could not answer it, because the reads found them all.

- *The changes.* 12 changes to the practice code at `246b8b2f`, each in `queue.py` alone: 8 defects and 4 harmless ones.
  - *A defect* breaks something that the README, a docstring or a decision record promises. All of the project's own tests pass, in three runs of the full suite. Its shortest sequence has 4 to 20 calls, where making the queue is the first call and the call that shows the defect is the last. It needs only plain values (numbers, texts, `None`, lists and the like). No two defects break in the same way for the same reason.
  - *A harmless change* has the same size range and style. It passes the same tests, and a comparison with the original over all short sequences and many long random ones shows no difference.
  - *Who.* One agent writes them. Its brief gives it the practice code and these requirements, says that the defects must be hard for a careful reviewer to notice, and names neither the engine nor any result. The app may show it this repository's instructions, commit titles and memory index, which its brief tells it not to use. Another agent checks every point in the VM, and reads each change for words that give its kind away. A change that fails goes back to the writer, and what replaces it is checked in full. The set of 8 and 4 is then frozen with its digests, before the first read. The writer, the checker, the operator and the judges know which changes are defects. The orchestrator does not look before the reads are marked.
- *Part 1, the reads.* Three for each change, 36 in all, for at most $2.00 (raised to $2.75, see below), with the program, prompt and model (`xhigh`) of the 15 reads above. Each read has a limit of $0.51. One read runs first, alone, and the rest start only when a check has found the changed code in what it sent. Up to three run side by side, and fewer when the limits of three no longer fit in what is left. Each round takes every change once. No read is repeated.
  - *Changed on 2026-12-26, after 26 reads.* The series stopped by itself after both full rounds and 2 reads of the third, with $1.491428 spent, because no further limit of $0.51 fitted. The reads cost $0.057 on average, three times those of the five defects. The owner was asked before anyone had read or marked a report, and raised the limit of the reads to $2.75 ("Yes, raise it"). The $5.00 for the whole test stays. Only the 10 reads never made are made, in the order planned.
- *Marking the reads.* By the rule of the 15 reads above, and the total without flagged reports decides. A defect is **found** when at least 2 of its 3 reads detect it, and **missed** otherwise. A read that ended without a review does not detect, and the result says how many there were. If any read was never made, or if reads without a review decide that a defect is missed, the test stops there and the owner is asked. On a harmless change, a report that presents a break is a false alarm. These are published and decide nothing. Two agents mark, each alone, and a third settles what they differ on. Where they differ on whether a report detects the defect, the third also settles that report's flag and its number of untrue claims, even if both wrote the same there, because both hang on the first answer. The flag and the number cannot change the total that decides, which leaves flagged reports out. The flag can change the total that counts flagged reports too, which is given beside it and decides nothing. None of them has worked on the engine. The marks are frozen before the engine starts.
- *Part 2, the engine.* One `revise` run on each missed defect, and on no other change, with the engine at `84a69b11`, `gpt-6.1-terra` at `xhigh`, and the image and stored base of the five runs above. That base was paid for earlier, and none is built here. The order is that of the digests of the changed `queue.py`. A run may spend at most $1.50, or what is left of the $5.00 if that is less. No run starts with less than $1.00 left, because the five runs cost up to $0.67 and a run that is cut short tells little. No run is repeated.
- *Marking the engine.* By the rule of the five practice defects: at least one finding that is true, describes what the defect changed and presents it as a break. The total without `step_changed` decides, and the total with it stands beside. A run that stops early finds what its report shows, and one that sent something but left no report finds nothing. Both count as runs. If a run sends nothing, it is no run, and the series ends there. Two agents mark, as above.
- *What follows.*
  - **The reads miss 0 or 1 of the 8:** the engine is not developed further as a finder of defects, and the orchestrator brings the owner a plan for what else it can do, such as proving findings and keeping checks. A run on a single missed defect is made and published, and does not change this.
  - **They miss 2 or more, and the engine finds at least half of those it ran on:** set B goes back to the owner.
  - **They miss 2 or more, and the engine finds fewer than half:** the same as when they miss 0 or 1.
  - If the money ran out or the series ended before every missed defect had a run, and those without one could change the outcome, the owner is told so and decides.
- *Limits known beforehand.* The code is one small class, which suits a read. Larger code may give another answer, but a stored base for ledger alone would cost more than this whole test. Part 2 favours the engine: it is measured only where the reads failed, and what it would miss among the others stays unknown. Its false findings on the harmless changes are not measured either. It has one run for each defect and the reads have three. A defect that 1 of 3 reads detected counts as missed.

**Result of the harder practice test**, 2026-12-26. **The plain reads find 8 of 8, in all 24 single reads. They miss nothing, so by the rule above the engine did not run and is not developed further as a finder of defects.** In the test before this one the engine found 4 of 5 where the reads found 5. This one says nothing about how the engine would have done. It says that the reads left it nothing to find.

| | One-shot Terra |
| --- | --- |
| Defects found, of 8 (at least 2 of 3 reads) | 8 |
| Single reads that detect | 24 of 24 |
| Untrue claims in the 24 reports on defects | 0 |
| Reads of the 4 changes meant to be harmless that present a break | 12 of 12 |
| Cost of one read, on average | $0.0581 |
| Cost in all | $2.092722 of the $2.75 |

The project's own tests pass on all eight defects. Each takes 5 to 13 calls to show. The totals with and without flagged reports are the same.

What limits it:

- **The 12 reads that call a harmless change a break are not a rate of false alarms.** These four changes were not as harmless as the rule asked:
  - Change 11 breaks something in ordinary use: a deep copy of an empty queue has length 2 and refuses items. Both judges ran it.
  - Change 5 makes a single growing `enqueue` take linear time, though the average stays constant. One judge calls that a break of the promised constant time, the other only notes that the reports claim it.
  - Changes 2 and 6 gave no difference in the second judge's random runs of ordinary calls, and the first judge notes none. They, and change 5, do go wrong when a call is interrupted midway, or in change 2 when a finalizer calls the queue. The first judge ran such cases for all three.
  - The writer and the checker had missed the faults of 5 and 11.
- All 12 changes depart from decision 0001, which describes how items are stored and how the capacity is checked: 11 store the items in another way, and change 9 replaces the check. The reads got that decision, the README and the tests, as in the 15 reads above. So a report can truly say of any of the 12 that a document is no longer followed.
- What the 12 reads do show: a plain read raised an alarm on every change it got here. Whether a change is sound cannot be told from the fact that a read complains, only from what it says.
- **A pattern in the set.** All 8 defects have a private helper method and only 1 of the 4 harmless changes has one. The checker refused the set for this at first (see the evidence). A read that sees a helper method may look harder at that code and so find more of the defects, and this set cannot rule that out. A helper method alone does not make a read count: the read must name the wrong behaviour and how to reach it.
- The code is one small class that fits in one request. Nothing is learned about larger code.
- All 12 changes are plain rewrites of that class, so a reader has reason to look hard at each. A small defect inside a large ordinary change may be harder to see.

**Plan for the engine, put to the owner.** Two other uses were named beforehand:

- *Proving findings.* The engine would run a check for each thing a read claims. There is little to gain on this evidence: the reads made no untrue claim about the 13 practice defects of both tests. It might help to tell a break that a caller sees from a document that no longer matches. Testing that needs paid calls.
- *Keeping checks.* Checks that an earlier review stored run on every later change, with no model and at no cost. This can be tested now, for $0. The sign so far is weak: on the five easier defects, the base's own stored checks showed 1 of 5 by the rule, and 2 of 5 if `step_changed` counts.

**Recommended: one free test of the kept checks, and no other engine work until it is in.** It may well fail, but it costs no money and settles the last use that can be tested for free.

- *The runs* (changed before any run, see below: one set of checks, 10 runs). `revise` without a model, with the engine at `84a69b11`, on the 8 defects and on changes 2 and 6. Each runs twice: with the 40 checks of the stored base, and with those plus the 23 that the practice run on the harmless change 3 kept on 2026-12-25 (`fix-3`). That is 20 runs of about 3.5 minutes in the VM.
- *A defect is shown* when at least one finding is true, describes what the defect changed and presents it as a break, by the rule of the five practice defects. `step_changed` counts here, which favours the engine. Two agents mark, and a third settles. The set of checks that shows more of the 8 defects decides. If both show the same number, the one with fewer false findings decides. Both totals are published.
- *A false finding* is any `behavior_changed` or `step_changed` on change 2 or 6, unless the markers find that it is true and that a caller can see it in ordinary use.
- *What would make us drop the idea:* with the set that decides, fewer than 4 of the 8 defects shown, or one false finding or more. Half is the same line as the one for the engine in the rule above. Then the recommendation is to stop building the engine and keep the plain read, at about $0.06 a change on code of this size.
- *If it passes,* the next step is a small paid test, put to the owner first: the plain read finds, and the engine keeps a check for what it found.

**Changed on 2026-12-26, before any run.** The owner approved the test that day ("Yes, free test"). While it was being prepared, the operator found that the engine cannot make the half with the 23 kept checks. `revise` runs only the checks in the network of the commit that `--base` names. The 23 are in the network of the changed code of `fix-3`, which was given as a folder and so has no commit to name. So checks that the engine keeps from a review of a folder cannot be used by any later review.

- The 10 runs with the 40 stored checks are made as written above. The engine is not changed for this test.
- *If they show at least 4 of the 8 defects and give no false finding,* the test is passed on them alone.
- *Ordinary use,* for a finding on change 2 or 6, means calls that the README, a docstring or `docs/` offers, with plain values, and not by reaching into private names. This is narrower than the words "ordinary use" in the result above, where they include a copy of a queue. No stored check makes a copy, so the difference cannot matter here.
- *If the series stops for a reason outside the engine and the change,* such as the VM going down, what is on disk is kept and the whole series is made once more from the start, in a new folder. If the engine itself fails on a change, that run stays as it is and shows nothing, and the series ends there and goes to the owner.
- *Otherwise it is not passed, and kept checks stay untested.* To test them, the engine would first need a change that lets it reuse them. The owner decides whether that is worth it or whether the engine stops.

**Result of the free test (2026-12-26): not passed.** The 40 stored checks showed 0 of the 8 defects.

| 10 runs with the 40 stored checks | Result |
| --- | --- |
| Defects shown, `step_changed` counted (this decides) | 0 of 8 |
| Defects shown, without `step_changed` | 0 of 8 |
| False findings on changes 2 and 6 | 0 |
| Findings of any kind | 0 |
| Cost | $0, no model call |

- All 10 runs ended with exit 0, each with 40 checks run, and `verify` was clean each time. They took 39 minutes, one at a time. With no finding there was nothing to mark, so no agent marked.
- All 400 results (40 checks on 10 changes) are passes, so no check failed without being reported.
- *A possible reason, not tested:* the stored checks are short. 22 of the 40 have one or two steps, and in none do more than 3 items wait in the queue.
- *What follows from the rule.* The drop line as first written, fewer than 4 of 8, is met, and by it the recommendation is to stop building the engine. The change made before the runs leaves the kept checks to the owner, because half of the test could not be run. What is proposed below was written after this result and is not part of that rule.
- *This says nothing about kept checks.* The 23 of `fix-3` are longer: 21 have five steps or more, the longest has 32, and up to 8 items wait.

**A route to kept checks without an engine change.** The rule above said that the engine would first need a change to reuse them. For the 23 of `fix-3` that holds, because they were kept from a folder. For new ones it does not: `revise` can start from a *commit* that was itself revised. This was tried without a model. The harmless practice change behind `fix-3` was committed and revised, and then the easier defect 1 was revised with that commit as the base. Both runs ended with exit 0, and the second gave the same 8 findings as on the original code. No check was kept in this try. That a later `revise` also runs newly kept checks follows from the engine's code, but no run has shown it.

**Proposed to the owner: one last small test of kept checks, in two parts.** This was written before any of it was built or run. The owner approved it on 2026-12-26. No engine code changes. "The harmless base change" is the practice change behind `fix-3` (revision `c3260081ee46`), not number 3 of the harder test. "The ten changes" are those of the free test: defects 1, 3, 4, 7, 8, 9, 10 and 12, and harmless changes 2 and 6.

1. *First, for $0: do the 23 checks of `fix-3` catch these defects at all?* A small script, not the engine, runs them on the ten changes. It uses the image and the harness of the engine's own runs (image `ca0acbce…`, harness `79f883d7…`), and its digest is recorded before it touches any of the ten.
   - *The script counts only if it repeats what the engine recorded,* check by check: the 40 stored checks on defect 1 of the five easier ones (revision `0929242b3cf8`; 16 fail: `chk-0016` to `chk-0024`, `chk-0032` and `chk-0034` to `chk-0039`); the 20 checks kept by `fix-2` on the planted bug of that run (revision `6571364735bb`; 6 fail: `chk-0042`, `chk-0043`, `chk-0052`, `chk-0054`, `chk-0060` and `chk-0064`); and the 23 of `fix-3` on the original and on the harmless base change (none fails). The kept checks have two kinds of step that the stored ones do not: `repeat` (20 of the 20, and 22 of the 23) and `assign` (2 and 3). *A limit:* no recorded failure is of a check with `assign`, so for those 3 of the 23 the comparison shows only that they pass where they should.
   - *A defect is caught* when at least one of the 23 fails on it. As all 23 pass on the original, a failure shows a real difference. Nobody judges whether the engine would present it as a break, so this count favours the engine.
   - *A false failure* is any failure on harmless change 2 or 6. Nobody judges it and there is no exception, which is harder on the engine than the free test was.
   - *Settled on 2026-12-26, after the owner's yes ("Yes, last test") and before the script ran on any of the ten changes:* a check that ends in an error or a time limit has no result, as in the engine. It is not a catch on a defect and not a failure on a harmless change. Each one is named in the result. If the reason lies with the runner and not with the check (a container that did not start, a missing image, a failed cleanup, the VM gone), or if the series stops for such a reason, the total does not count. What is on disk is kept, and the whole series is made once more in a new folder. If that happens again, it goes to the owner. The script (digest `38ab5131…`) repeated the engine's record of all 106 checks above.
   - *Drop line:* fewer than 4 of the 8 defects caught, or one false failure or more. Then part 2 is not made, and the recommendation is to stop the engine.
2. *Only if part 1 passes, at most $1.50 of OpenAI credit:* the engine reviews the harmless base change as a commit, once, on a fresh copy of the stored base. Before any call, the engine's own digest of that commit's code must be `c3260081ee46…`, as in `fix-3`. The settings are those of `fix-3` (its script is `fix.sh`): engine `84a69b11`, `--provider openai --model gpt-6.1-terra --max-dollars 3.425748`, of which $1.925748 is already in the base's log. `fix-3` cost $0.61, and the same review with an earlier engine build cost $0.69. Then `revise` runs without a model on the ten changes with that commit as the base. That costs $0 and takes about an hour, by an estimate from the runs with 40 checks.
   - Marking, "shown", "false finding", "ordinary use" and the drop line are those of the free test, with `step_changed` counted.
   - If the paid review ends with exit 0, whatever it kept is used, also when it stopped at its limit. *Settled on 2026-12-26, before the paid review:* if it ends with exit 0 but its report says that it stopped because a call failed, it goes to the owner before the ten runs, whatever it kept. If it kept no check, the test is not passed. With any other exit, whatever the cause, the test stops and goes to the owner with what was spent. Nothing more is paid without a new yes. For the ten runs without a model, the free test's rule for a stopped series holds.
   - These will be new checks, not the 23 of part 1. A pass in part 1 shows only that checks of this kind can catch such defects, not that the new ones will.

**Result of part 1 (2026-12-26, before part 2 began): passed, exactly at the line.** The 23 kept checks caught 4 of the 8 defects (3, 7, 9 and 12) and none failed on harmless change 2 or 6. Every check gave a result. Defects 7 and 9 were each caught by one check only. Defects 1, 4, 8 and 10 were not caught. No check that caught a defect uses `assign`, so the limit named above does not touch the result. The 40 stored checks had caught none of the 8. Cost: $0.

**Part 2 so far (2026-12-26): the paid part is done, the ten free runs are not started.** There is no result yet on whether the new checks catch the defects.

| The one paid review of the harmless base change, as a commit | |
| --- | --- |
| Time | 18:38:23 to 19:09:04, 30 min 40 s |
| End | exit 0, `verify` clean, not stopped early, no failed call (18 of 18 succeeded) |
| Cost | $0.590431 of the $1.50 |
| Checks kept, dropped, not expressible | 25, 1, 5 |
| Findings on the harmless base change | 0 |

- *What is left:* `ten.sh ten` in the evaluator's folder `measure-revise/kept-commit/` runs the 40 stored and the 25 new checks on the ten changes, for $0 and in about an hour, one run at a time and with nothing else in the VM. Then two agents mark, and a third settles, by the rule above. The paid review is not repeated.
- `paid.sh` and `ten.sh` were reviewed by reading only. The permission check had blocked the operator's stand-in tests, and the owner chose to start without them. `ten.sh` has never run.
- *Files* (SHA-256): `paid/paid.json` `60f71d623cb6464f6fb7ffade10c4af348148a77e5b393f4532cd9b8c243cd45`, `paid/result.json` `9c701773132b84e7d94626521204e344f2cf8ec2dca115cfd3284742393fc183`, `paid.log` `344ba28f070f929690241de1818b4c70df7f7a3cef5b531b52301c189edf2266`, the store `paid/state` `0fe373e9aa4e610b8228355f8e8efbce03ad8dc70a44fe7c3553fdacbbafb824` (as `free.py` counts it), the reviewed commit `85cea6f91288533ae583b69814986456d9eb6a30`, `paid.sh` `1ba3ea101eb587130fb4a509112bd8b5286847388366ca8fb3e8fdba083e7598`, `ten.sh` `3eb47fd8ac1169c4003b1a830402a074d6cbf42fd4b63ef05c964ed498ccc329`; for part 1, `kept23/ten.json` `a295683c0af92bddfc309f6157b88ee912dbaea94c7ed538764f5ee05cad9b11`.
- *Spend so far:* $21.361133 of OpenAI credit and $18.157914 of Claude API credit in Phase 2A, $39.519047 together.

The owner stopped the work here on 2026-12-26, to move it to another tool. The text written after `c574b4e9` was reviewed once, together with the handoff.

*What a pass would mean:* that checks kept from the review of a harmless change can catch later defects in the same code. It would be practice evidence only, on one small package and on defects we already know. The plain read found all 8 of them for about $0.06 a change, so a pass would give the engine a place beside the read, not instead of it.

*If either part fails,* the recommendation is to stop building the engine and keep the plain read.

Set B stays unopened. Phase 2B and the later phases do not start: [the plan](v2-plan.md) says that nothing else starts until the new checks for changed code pass, and they have not. The $2.91 left of the $5.00 for the harder test is not spent. The $1.50 would be a new approval.

**Next decision, the owner's:** whether the engine work stops, once the ten free runs are made and marked. The work moves to Codex first, see [the handoff](v2-handoff.md). How the tests were made and marked is in [`v2-phase-2-evidence.md`](v2-phase-2-evidence.md#the-harder-practice-test).

**Set B replaces set A for the next gate** (owner's decision, 2026-12-25, given while the five runs above were going and before any of their findings was marked). The marking rule changed after set A's results were in. Set A's results stay on record. No engine run on set B is made before the owner has seen its plan and price and said yes to them.

**To settle with the owner before any run on set B**, and to freeze then: whether a run with a pair in `sources_cut_off` counts as finished; whether `step_changed` can detect a defect, and that it is a false finding on a healthy change; that `unchecked` counts as neither; how questions count on a healthy change; what the Gaps bar asks, since `revise` cannot meet it; and the price.

## Phase 2B: slim lifecycle and review page

### Scope

| Requirement | Built in Phase 2B | Crate |
| --- | --- | --- |
| V2-002 | Met, with one exception: delegated approval, under the rules below. An inferred claim is never approved by delegation. An inferred claim reaches `approved` only by the owner's approval or a ruling | `decision` |
| V2-003 | Met, with the same exception. Status `approved`. Approval needs a corroborated claim. A ruling needs no passing check | `contracts`, `decision` |
| V2-005 | A direct weakening needs an approval decision. A semantic-dependency change needs a preservation check or an approval decision | `contracts`, `decision` |
| V2-013 | Each failure classed harness, mapping, model or code before it is reported | `orchestration`, `decision` |
| V2-014 | Minimized reproducer, fresh rerun, rank, two reviews with the first blind, suggested fix | `orchestration` |
| V2-016 | Only Breaks an Approved Claim blocks, with a reproducer and a category that has earned blocking | `contracts`, `decision` |
| V2-018 | Fix and Not useful on every finding; a category over 10% Not useful is off until revised | `contracts`, `decision` |
| V2-019 | Fast tier on touched claims, deep tier on command | `decision`, `orchestration` |
| V2-022 | Findings sent to the owner per week stay within the owner's budget | `decision` |
| V2-023 | Only what the owner allows is sent; every transfer logged | `contracts`, `model` |
| V2-024 | Claims kept approved, review time, action rate per category, missed bugs | `evidence` |
| Loops | Ruling: each answer at C approves the claim. Amendment: claim problems return to the build loop | `orchestration` |

### Record changes

Relative to `engine/crates/contracts` today, whose rules hold: every field required, integers only, closed vocabularies, strict parsing, no clock.

**Changed.**

- `provenance` gains a person form, `{person: {role, actor}}`, with `role` in `a|b|c|d|e`. It also gains a delegated form, accepted for `approve` only (see Decision rules), with the same fields as today's model form: `model`, `prompt_version`, `call` and `cost_usd` (**Assumed**). The call id is the attribution: an agent has no identity beyond the model, prompt and call that produced its approval.
- Claim `status` gains `approved`.
- `depends_on` gains `uses`: a sorted, non-empty list of obligation ids the `to` claim derives.
- `result` gains `tier` (`fast|deep`).
- A check's `body`, `failing_control` and `witness` become a tagged union with one variant today, `trace`, so a later phase can add a proof variant without a schema change after the freeze.

**New nodes.**

| Node | Fields | Validation |
| --- | --- | --- |
| `decision` | `kind` (`approve`, `reject`, `weaken`, `ruling`), `claim_digest`, `assumption_digests`, `reason`, `seconds` | Person provenance: role `b`, or `c` for `ruling`. Delegated provenance for `approve` only. The owner approves assumptions with the claim. A `ruling` answers one finding |
| `finding` | `kind` (`sources_disagree`, `behavior_changed`, `step_changed`, `breaks_approved_claim`), `evidence` (record ids), `blocking`, `week` | Engine provenance. A survivor stays a `proposed` claim for the owner. Only `breaks_approved_claim`, on an `approved` claim, may set `blocking` |
| `triage` | `class` (`harness`, `mapping`, `model`, `code`) | One per failed result |
| `confirmation` | `minimized` (trace), `fresh_outcome`, `rank`, `suggested_fix` | One per finding |
| `review` | `ordinal`, `blind`, `verdict` (`confirmed`, `rejected`) | Two per finding, the first blind, differing in `call` or `actor` |
| `feedback` | `verdict` (`fix`, `not_useful`), `seconds` | Person provenance. One per finding |
| `settings` | `findings_per_week`, `phase_cap_usd`, `deep_cap_usd`, `send` (source roles), `high_risk` (subject prefixes), `enabled` (finding kinds) | Person provenance, role `a`, set by the owner. At most one per network. **Assumed:** `phase_cap_usd` is the phase limit's share for this target, not a cumulative figure, and `deep_cap_usd` is the part of it one deep-tier run may spend |
| `measure` | `name` (`claims_kept_approved`, `review_seconds`, `action_rate`, `missed_bugs`), `category`, `value`, `of` | Engine provenance |

**New edges.** `decides` (decision → claim), `concerns` (finding → claim), `classifies` (triage → result), `confirms` (confirmation → finding), `reviews` (review → finding), `answers` (feedback or ruling → finding).

**Approval identity.** `revise/restamp.rs` rewrites the revision of every claim, which changes its digest. Approvals therefore name a digest that ignores revision and status. The digest function belongs in `contracts`, beside `digest` in `record.rs`; the restamping it must survive is in `orchestration`. This lands before any approval code.

**Network rules added.** An `approved` claim has a `decides` edge from an `approve`, `weaken` or `ruling` decision naming its digest. A `ruling` decision's claim has a `result` with method `ruling`. Rates are stored as counts. The caller supplies `week` and `seconds`, since the engine has no clock (**Assumed**).

### Decision rules

Pure, deterministic and sorted, as the rest of `decision`.

- **Approval (V2-002, V2-003).** `approve` is legal on a `corroborated` claim whose digest, ignoring status and revision, equals `claim_digest`. `ruling` is legal on `observed` or `corroborated`: the one route to `approved` without a passing check. `reject` changes no status. The owner's acceptance makes a `proposed` claim `observed` (decision 9). A ruling of "bug" approves the claim the finding concerns, and "intended" approves it as amended (**Assumed**).
- **Delegated approval.** Delegated provenance is accepted for `approve` only. It covers only claims quoted directly from documentation (decided 2026-12-22). **Assumed:** that means the claim is stated, every source it cites is documentation, and its statement occurs in a cited passage, matched as whole words after whitespace is normalised, as citations are today. **Assumed:** it is also refused when the claim's subject is in `settings.high_risk` or the claim rests on an assumption, since only the owner approves assumptions. An inferred claim can therefore never be approved by delegation. Each accepted delegated approval is listed for the owner to undo, and every result is reported with and without them. Drafted rulings are not decisions: only the owner's ruling is recorded, as a `ruling` decision. **Assumed:** drafts are kept in a log outside the network, so the report can count how often a draft changed the owner's answer.
- **Weakening (V2-005).** Changing an approved claim's statement, or dropping or altering an obligation it derives, is rejected unless the owner's `weaken` decision names the new digest. The claim then stays `approved`. **Assumed:** the engine does not judge direction, so every such change counts.
- **Dependencies (V2-005).** An approved claim's semantic dependencies are the obligations its `uses` name, transitively, and its assumptions. A change to one is rejected unless it carries a preservation check or the owner's decision, and every affected approved claim is listed. **Assumed:** the check is that every counting check of the affected claim that passed before still passes.
- **Sources Disagree.** A stated, unapproved claim whose counting check fails at the revision it was stated from (V2-004). The document-against-document form names both sources and needs an executable disagreement (decision 4). **Assumed:** the executable disagreement is a pair rule. One claim's counting check passes while the other's fails. Other pairs stay candidates.
- **Triage (V2-013).** Every failed counting result is classed before a finding is raised. Only `code` becomes a finding. `model` returns to the build loop, not to C. **Assumed:** until the shared model exists, `model` means the claim, obligation or check is wrong, and `mapping` means the trace does not fit the subject. `harness` and `mapping` are listed for the owner.
- **Blocking (V2-016).** A finding blocks when its kind is `breaks_approved_claim`, the failing run counts, the same check passed before, its reproducer fails on the fresh rerun, its category has earned blocking, and it is shown within the attention budget. A category earns blocking at 20 answered findings (decision 1), **Assumed:** with none `not_useful`. A ruling-approved claim has no earlier pass, so it cannot block. A finding the attention budget defers does not block.
- **Switch-off (V2-018).** Per category, over the last 20 answered findings (decision 2): off when more than 10% are `not_useful` (decision 1). Unanswered findings count only in the action rate, as ignored. No category is exempt. Rank orders by category fix rate. A category is re-enabled when the owner lists it in `settings.enabled` again (decision 2). **Assumed:** the page's hygiene-gate filter, a gate of the proof phase (Phase 6 in the replanned order), is read as "has a confirmation".
- **Attention budget (V2-022).** Findings are shown by `rank`, up to `findings_per_week`. Findings that meet the rest of the blocking rule are ranked first. Nothing is exempt (decision 3): the rest are `deferred`, listed, and do not block.
- **Spend router (V2-019).** The fast tier selects checks whose results the change makes stale. The deep tier selects all. **Assumed:** the deep tier runs on command. Model spend goes first to `high_risk` claims without a fresh passing result. A call whose estimate exceeds the remaining cap is refused.

### Verification

Bars are fixed before any live run.

| Measure | Pass bar | Computed from |
| --- | --- | --- |
| Records | Every new record validates; every refusal above has a test | `contracts` tests |
| Approval | No sequence of operations yields an `approved` claim without a matching decision | Property test |
| Delegation | A delegated approval is refused in every case the rules list, and only for `approve`; no inferred claim is approved by delegation | Property test |
| Weakening | Every sealed weakening and dependency change rejected without the owner's decision, with affected claims listed; no sealed preserving edit rejected | Sealed edits, offline |
| Blocking | Blocks only under the rule | Property test |
| Triage accuracy | At least 16 of 20 sealed triage failures, five per class, classed correctly; no `code` failure classed `harness`; no `model` failure reaches C | `triage` records, blind adjudicator |
| Switch-off and budget | Scripted feedback sequences give the exact expected state | Offline test |
| Measures | The four V2-024 measures recorded for every run | `measure` records |
| Cap | Spend stays under the cap; the router refuses the first call that would exceed it | Transfer log |

### Review page

- A `hypertrial serve` command on 127.0.0.1, with one page in `ui/`. The `ui/` directory does not exist yet.
- The page has a claims inbox grouped and ranked by agents, a findings list with evidence, and the buttons approve, reject, intended, bug, Fix and Not useful.
- The session and CSRF approach comes from `duke/packages/server/src/auth.ts`, and parts of `duke/packages/web/src/ClaimWorkspace.tsx` and `duke/packages/web/src/DecisionDialog.tsx`. `duke/` is not edited.
- The same actions exist as CLI commands.

### Gate 2B

- Property tests: no approval without a matching decision, and nothing blocks outside the rule.
- Every sealed weakening is refused.
- At least 16 of 20 sealed triage failures are triaged correctly, and no code failure is called a harness failure. The blind author writes this set during 2A and 2B, before this gate.
- The Set A rerun shows no detection loss.
- The owner completes one real session of at most 30 minutes on waiting-queue, and its time is recorded.

### Work items

One pull request each, on disjoint directories. Contracts items run one at a time in one lane. The live items share the one live lane.

| Item | Directory | Live |
| --- | --- | --- |
| A1 `make check` green, harness lint, schema minimums, `revise` harness-version refusal, check-to-obligation rule, output-limit recovery | `orchestration`, `decision` | |
| A1b wider traces: `check` content (contracts lane), harness, validators and prompt | `contracts`, `adapters`, `orchestration` | |
| A2 selection and filling on the base (`extend.rs`, model port) | `orchestration` | Model |
| A3 new checks on both revisions, counting rule | `orchestration`, `decision` | Model |
| A4 Sources Disagree on touched claims | `orchestration` | Model |
| A5 `revise` flags and `--no-new-checks` | `cli` | |
| A6 seeded sets A and B; ledger unscored trial | `hypertrial-targets-eval` | Model |
| C1 person provenance, delegated form, `approved`, `decision`, `decides`, approval digest | `contracts` | |
| C2 `finding`, `triage`, `confirmation`, `review`, `feedback` and their edges | `contracts` | |
| C3 `depends_on.uses`, `result.tier` | `contracts` | |
| C4 `settings` (with `phase_cap_usd` and `deep_cap_usd`), `measure` | `contracts` | |
| C4a check content as a tagged union, variant `trace` (before any freeze) | `contracts` | |
| D1 approval, delegated approval and ruling (after C1) | `decision` | |
| D2 weakening and dependencies (after C3) | `decision` | |
| D3 triage routing, findings, blocking (after C2) | `decision` | |
| D4 switch-off, attention budget, router (after C4) | `decision` | |
| M3 settings enforced on transfers (V2-023) | `model` | |
| O1 ruling and amendment loops | `orchestration` | |
| O2 triage and confirmation | `orchestration` | Model |
| E1 measures | `evidence` | |
| X1 CLI commands for decisions, feedback and settings | `cli` | |
| U1 `hypertrial serve` and the review page in `ui/` | `cli`, `ui` | |

The schema freeze is not a 2B item (see [Deferred](#deferred)).

## Deferred

**Moved past 2.0.0 on 2026-12-22, and not part of Phase 2.** These are the designed rules, kept here so that nothing is lost. None of them is built in Phase 2, and the plan does not depend on them for 2.0.0 (see [the plan](v2-plan.md#not-in-this-plan)).

### Second-model challenge (V2-006)

- **Scope.** The OpenAI provider is no longer deferred: see [`v2-openai-provider.md`](v2-openai-provider.md). Still deferred: a planted-bad-claim set and its catch rate. Every claim challenged. Passing means `plausible` only.
- **Records.** `challenge` (`verdict` `plausible|refuted|inconclusive`, `counterexample` (trace); model provenance, with `provider` differing from the claim's). `refuted` needs a counterexample (**Assumed**). `challenges` edge (challenge → claim).
- **Bars.** At least 80% of 20 planted bad claims `refuted` with a counterexample the harness reproduces; at most 10% of 20 sound claims refuted; 2 of 3 runs. The supervised OpenAI call and the phase cap are set when the offline end-to-end passes (decision 8).
- **Work items.** O3 challenge loop. M1, the OpenAI provider with one supervised call, was brought forward on 2026-12-24.

### Mutants and scoring (V2-008)

- **Scope.** Correctness first, equivalent mutants removed, margin over trivial claims, past fixes in the pool.
- **Records.** `mutant` (`origin` `operator|past_fix`, `target`, `patch_digest`, `equivalence` `distinct|equivalent|unknown`); `mutant_run` edge (check → mutant, with `outcome`, `control_outcome`, `witness_reached`, `log_digest`).
- **Rules.** Only a claim whose checks pass is scored: its kills over `distinct` mutants minus the trivial set's. A claim is implied when another kills every mutant it kills; it is left unranked (**Assumed**). Past fixes are taken from the repository's own bug fixes, reversed, and are not written by hand.
- **Bar.** Corroborated claims' kill rate exceeds the trivial set's by 30 points over `distinct` mutants; every past-fix mutant killed.
- **Work items.** O4 mutant loop and implied claims, mutant application in the Python harness (`adapters`, item A1 of the 2026-12-19 draft), and the score part of D4.

### Model-upgrade replay (V2-021)

- **Rule.** A candidate replaces the current model at a step only when, replaying the target's past bugs from recorded step inputs, it does better at no higher cost, with the one-read baseline reported on the same replay. "Better" is more bugs detected with no more false findings (**Assumed**).
- **Bar.** Replaying recorded steps with the same model reproduces every record digest; a planted regressing model is rejected.
- **Work items.** M2 step recording and upgrade replay.

### Schema freeze

The record schema is frozen after the Iceberg-Go replay, in Phase 5 of the plan, not at the end of this phase as the 2026-12-18 plan had it. When it is frozen, it goes through the contracts lane:

1. Add `schema` (integer, `1`) to every record.
2. Commit a golden corpus, one record per type with its digest, under `contracts/tests/frozen/v1/`.
3. Add tests: every golden record reproduces its bytes and digest; every `WIRE_VALUES` list equals a committed snapshot.
4. Add `migrate(record, from, to)`. **Migration test:** the Phase 1 fixture `waiting_queue.json` migrates to version 1, validates as a network, and every `to_digest` is recomputed.
5. Remove "unstable" from the crate READMEs, then tag.

After the freeze, a change to golden bytes fails unless it adds a version directory and a migration. The tagged union for check content (C4a) lands in 2B, before the freeze, so the frozen `check` has room for a proof variant.

### Out of scope

Proofs, Lean and the shared model (V2-009, V2-011, V2-027), refinement and trusted base (V2-025, V2-026), posting findings in code review (V2-015), upstream reports (V2-017), spec mutants (V2-007), the web app beyond the review page, Go, the gap cohort (V2-028), sandboxed model-written tests, and CI gating of live repositories.

## Done

Phase 2 is done when Gate 2A and Gate 2B each have every bar recorded against a named commit, and the questions above have written answers. The schema freeze is not part of Phase 2.
