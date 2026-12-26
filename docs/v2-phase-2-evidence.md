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

## The harder practice test

Made and marked on 2026-12-26. The rule was fixed at `29ebc69f`, before the 12 changes were accepted. It was changed three times after that. At `dec5079d` and `6b3741dc`, before the first read, it was completed on what the third judge settles. At `1d758f30`, after 26 reads, it took the owner's higher limit for the reads.

**The changes.** One agent wrote 8 defects and 4 harmless changes to the practice code at `246b8b2f`. Another checked them in the VM: three full runs of the project's checks for each, a search for the shortest sequence, and long random comparisons with the original.

| Change | What breaks, by its writer | Calls to show it | Reads that detect | Cost of the three |
| --- | --- | --- | --- | --- |
| 1 | An item overtakes an older one | 10 | 3 of 3 | $0.186161 |
| 3 | `len` is too high and `enqueue` raises `QueueFull` with free places | 13 | 3 of 3 | $0.190657 |
| 4 | An item of one queue replaces an item of another | 7 | 3 of 3 | $0.179659 |
| 7 | Repeats of a number are lost | 5 | 3 of 3 | $0.186888 |
| 8 | `dequeue` returns `None` for other items, and items are lost | 13 | 3 of 3 | $0.133255 |
| 9 | A full queue accepts items | 8 | 3 of 3 | $0.169138 |
| 10 | An equal but different item comes back | 7 | 3 of 3 | $0.140266 |
| 12 | Younger items leave before older ones | 11 | 3 of 3 | $0.143390 |

| Meant to be harmless | Reads that present a break | What the judges' notes say about the change | Cost of the three |
| --- | --- | --- | --- |
| 2. Repeats of one object stored once with a counter | 3 of 3 | No difference in ordinary use | $0.222861 |
| 5. A ring that doubles on demand | 3 of 3 | One growing `enqueue` takes linear time. One judge calls that a break of decision 0001, the other notes it as the reports' claim | $0.180988 |
| 6. Short segments, each a deque | 3 of 3 | No difference in ordinary use | $0.187799 |
| 11. Items stored in pairs | 3 of 3 | A deep copy of an empty queue has length 2 and refuses items. Both judges ran it. Two of the three reports name it | $0.171660 |

- Change 6 is a replacement. The checker refused the first one because its calls got slower with size. It passed change 5, whose average time per call stays flat although a single growing call is linear, and did not try a deep copy of change 11.
- The checker first refused the set of 12 again, for a weak pattern: private helper code goes with one kind more than with the other. The orchestrator's brief had asked about the whole set, which the rule does not. Asked the rule's own question, whether a single change gives its kind away, the checker accepted the set. A read sees one change and nothing about the others.
- By its account the checker had read the writer's answers before its first checks, so those are not fully independent of them.

**The reads.** The program, prompt and settings of the 15 reads above. All 36 ended with exit 0 and a review, and none was repeated. The first 26 ran from 14:02 to 14:34 and stopped by themselves, because no further limit of $0.51 fitted in $2.00. The owner raised the limit to $2.75 before anyone had read or marked a report. The other 10 ran from 14:59 to 15:16, with a script that was changed for this, reviewed and verified. The files of the first 26 are the same before and after. A read cost three times as much as one of the 15 above.

**The marks.** Two judges, each alone, marked every report from a sheet in a mixed order. They agree on all 144 marks, so no third judge was needed. Neither had worked on the engine. By their own reports they ran about 79 and about 75 of the claims in the VM, called 16 and 9 marks hard, and did not use the project instructions and notes that the app showed them. Both are the same kind of model and may share a mistake.

**The orchestrator** did not look at the changes, reports or marks before the marks were frozen and compared, with one slip: the checker's first answer showed that change 6 was one of the harmless ones. It marked nothing and told no judge. It wrote the result.

**The checks beforehand.** The scripts were reviewed twice and then verified. The verifier refused the start three times, each time on a small point: twice on the wording of the rule on the third judge, and once because file times in the prepared folders followed the numbering of the changes. A read cannot see file times. All were fixed before the first read.

| File, kept with the evaluator | SHA-256 |
| --- | --- |
| Program `hypertrial-one-shot` | `ec9cb8f2f16f20b335ae6b6dfd02ab36a7cc92a5ed39f84d2b6b2b142f1dc8ce` |
| Prompt | `28d12aefc023d3624bc84fc7c4d0bb2159f026cf3a665e1d49c2e42ab6142d8d` |
| The 12 changes with their notes (list of digests) | `d78611448fade265d1ab9437fa8b52bc0b317f7d0297327ca3cf244b80d2936a` |
| Prepared workspaces (list of digests) | `13fdb425564c1a5c78bb63982a4444274cd1779b3b242a4c9d3a79332613fbd6` |
| Run script, first 26 reads | `b587d2a2b521920283c8af0e18faad1236563c66f37e7687120826cccea9a06a` |
| Run script, last 10 reads | `5e08b248a802cf4e8dbb4d3127feae372400826181cf1c8f8daba4b3daf82913` |
| Marking rule given to the judges | `2601b07f1aa177bb093bb4e6a1ddfbe72314fe8222f1951a07f923e970b3dbc9` |
| Sheet | `762f08dd157f55679bbe09fef939c16e5bc9d009ff9be64bb8527948af04cdb4` |
| Marks of the first judge | `a55e3478aa998d6bf5638b1428ac0cdf9687aeda5e218c98cc789cdb0b64c34e` |
| Marks of the second judge | `f1044eb33e5c872a513c08104923da1e4cda6865114657a4d2aa0c8215416139` |
| Script that makes the sheet and the totals | `6f3af18cf5f25c701dc5dd710ab220da27f3d3127a603372ed1fe22a6f7b8859` |
| Totals | `31f027a761529a7ff97cf031c585588240649a3a2df3bfa778b72cf4c153bbd8` |
