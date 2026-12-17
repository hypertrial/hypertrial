# Hypertrial 1.1.0

Released 2026-12-17. The audit engine that was evaluated is commit `98ecb59`. This release differs from it only in the version number and documents.

## What changed since 1.0.0

- **Evidence a reviewer can trace.** Each conclusion links to a qualified check with its starting conditions and controls. Findings are reproduced in fresh runs and assessed twice, the first time blind. The report ranks gaps, stores replays and states how strong each piece of evidence is (#193 to #198, #214 to #216).
- **Faster audits that finish.** The specification loops converge, a verification round checks up to eight batches and makes its model calls together, and a stopped round resumes where it stopped (#204, #208, #210, #211, #213, #217, #220 to #223). A waiting-queue audit now takes about 20 minutes and $0.40 on `claude-haiku-5-5`.
- **Checks reach more behaviour.** A trace can assign and delete attributes, call `bool`, `in`, `repr`, `==` and iteration on an object, pass a built object as an argument, repeat a call, and loop over a group of steps with a counter (#227, #228, #232 to #234).
- **Suspected defects are listed.** A defect the audit noticed but could not reproduce appears in its own list in the report, apart from the bugs (#229).
- **Disputed requirements are marked.** A bug whose requirement two documents disagree about carries the open question (#235, #237).
- **Fewer holds.** A check proposal that runs out of tokens is split, and a refused amendment during verification is recorded as a gap while the round goes on (#223, #238).

## Evaluation

The release rule was fixed before the runs: on a blind set of waiting-queue variants, every seeded defect that the target's own tests miss must be reported as a bug in at least 2 of 3 audits. An independent adjudicator judged every result without knowing which tool produced it.

Three blind sets were run. The first two failed, each on defects the checks could not reach, and those sets then served as development data. The third set was written by an author who saw none of the engine changes.

| | Third blind set (2026-12-17) |
|---|---|
| Seeded defects reported | 6 of 6, each in 3 of 3 audits |
| Audits | 33, all completed unattended, none held |
| Time per audit | median 20 minutes, longest 30 |
| Cost per audit | $0.39 on average |
| Reported bugs judged false | 3 of 42 |
| Healthy and sound cases with no false bug | 8 of 9 audits |
| Contradictory requirement put to the owner | 2 of 3 audits |
| Empty requirement questioned | 0 of 3 audits |

A plain one-shot read of the same code by the same model also reported all six defects, at about $0.01 a run. The release rule does not compare the audit with it.

## Known limits

- **Values a trace cannot carry.** A trace passes JSON values only, so a defect that needs a tuple, set, bytes or `Decimal` is out of reach. So are mutating an argument after passing it, identity (`is`), import-time behaviour, `__all__`, class-level reads and concurrency.
- **Requirements that are too weak.** An empty or too-weak requirement is accepted as written. No audit in the evaluation questioned one.
- **A disputed requirement is still reported as a bug.** The mark adds the open question and changes no count.
- **The disputed mark is unreliable.** It marked 17 of 42 bugs in the evaluation, all of them on cases where no requirement is in dispute. It also misses a real dispute when the audit cites only one of the two documents. It reads which files a disagreement cites, not which side each takes.
- **A check may test an operation no document mentions.** All three false bugs in the evaluation were of this kind: a check iterated over a queue that does not support iteration and reported the error as a bug.
- **A loop's inner expectations** are tested only when the trace runs, not when the check is qualified.
- **Refused amendments.** The gap a refused amendment leaves stays in the report even if a later amendment for the same claim is approved. A refusal while obligations are being qualified still holds the audit. The judge that refuses can be wrong.
- **Resume.** A verification round that stops before saving anything is counted again when the audit resumes.
- **One target.** Hypertrial has only been evaluated on waiting-queue.
