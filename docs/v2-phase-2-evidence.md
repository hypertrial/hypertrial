# Hypertrial v2: evidence for the results of Phase 2

Detailed evidence for the results in [`v2-phase-2.md`](v2-phase-2.md), from 2026-12-26 on. The results, their limits and the decisions stand there. The files named here are kept with the evaluator.

## Reads of the five practice defects

Made and marked on 2026-12-26. The rule was fixed at `06296db6`. One sentence on reads that are never made, and one on up to three reads side by side, were added at `f3648d62`, before the first read.

**The reads.** `hypertrial-one-shot` on `gpt-6.1-terra` at `xhigh`, the same program and prompt as the 36 reads of set A. All 15 ended with exit 0 and a review, in 3 min 47 s. None was repeated. The script found the changed file and the diff in what each read sent. Beside them went the project's Python files, its tests, README, agent instructions and decision records, as for set A. A reviewer and a verifier each found, before the first read, that every workspace holds the practice code at `246b8b2f` and exactly one of the five changed versions that the engine got. The reviewer read the five diffs and found no hint at the defect in them. The limit was $0.51 a read and $2.00 in all.

| Defect | Reads that detect | Untrue claims | Cost of the three |
| --- | --- | --- | --- |
| 1. `enqueue` raises `QueueFull` one item too early | 3 of 3 | 0 | $0.037931 |
| 2. `len` never goes down after a `dequeue` | 3 of 3 | 0 | $0.051910 |
| 3. A new item overtakes older ones after a partial drain | 3 of 3 | 0 | $0.081313 |
| 4. `capacity` can be assigned | 3 of 3 | 0 | $0.060480 |
| 5. A waiting `None` is lost and `dequeue` raises `QueueEmpty` | 3 of 3 | 0 | $0.048268 |

No report was flagged and none left it open whether the change is a break, so the totals with and without flagged reports are the same.

**The marks.** Two judges, each alone, marked every report from a sheet in a mixed order. They had not worked on the engine, and their brief closed the engine's results to them. They had the writer's description of each defect, and were told to take nothing from it to complete a report. They agree on all marks, so no third judge was needed. Both reported to the orchestrator that they ran every claim about behaviour in the VM. The points below on how they worked also come from those reports.

- Both called the same 3 marks hard. The three reports on defect 3 also say that one `dequeue` now takes time that grows with the number of items. Averaged over calls the cost stays constant, but the project's decision 0001 asks for removals in constant time. Both counted the claim as true. If it were untrue, there would be 3 untrue claims and the same detections.
- One judge read the five descriptions together, after its own notes on all cases, and not one at a time as the brief says.
- Both judges are the same kind of model and may share a mistake. The app also showed them this repository's instructions, memory notes and commit titles. Both say that they did not use them.
- The orchestrator read the marks and notes after both sets were frozen and compared. It wrote the result.

**The checks beforehand.** The run script and the marking files were reviewed before the first read. The review found three faults of the run script after an interrupt, a crash or a changed limit. They were fixed by taking out restarts, and the second review was clean. A verifier accepted the setup and the limit. The second review of the marking files asked for two changes. One was about restarts, which no longer exist. The other was the missing rule for reads that are never made, which was then written down. No script was changed after the first read.

**The review of this text.** One independent review checked the text, the numbers and the digests, except that of the program. It found no main number and no conclusion wrong. What it asked for was changed, and by the owner's rule of 2026-12-26 for document-only changes there was no second review.

| File | SHA-256 |
| --- | --- |
| Program `hypertrial-one-shot` | `ec9cb8f2f16f20b335ae6b6dfd02ab36a7cc92a5ed39f84d2b6b2b142f1dc8ce` |
| Prompt | `28d12aefc023d3624bc84fc7c4d0bb2159f026cf3a665e1d49c2e42ab6142d8d` |
| Run script | `8a6e73ac49922bf64c03cf10be9236c23b2045430f71e705e64358e0bfaa6ba6` |
| Marking rule given to the judges | `9c9900571eb471459a6430ccc6e7e7e564d290b1905cdf8bbd02638f83e316bd` |
| Sheet | `fcd328a877a7aa9c4667a7decadc59931decdccdeff2b96462bab20d941b7fe8` |
| Marks of the first judge | `0ddb520ba6e44bfb8c91ab8752535cf5f0f956f14a473ac5356b717300290765` |
| Marks of the second judge | `6a6d2736bf9ead6383777a1a7c24847b61d8863e337673ab42d6f1ae389c95dc` |
| Script that makes the totals | `6773490886ec82cbd02485742a648b52705c0b70f94a9ecbea774074f4ae06d0` |
| Totals | `acb3b35930d5bddae98b67f0db1579f51cc479fd9b51e9c9bbd1c4cff9079e20` |
