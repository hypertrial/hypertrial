# One correction for an Audit reproduction

In a read-only local Audit, a pair reviewing a proposed reproduction can request one correction for a defect in the test or source contract. At least one reviewer must choose `revise`, and both reviewers must choose `accept` or `revise`. A reviewer who needs an owner decision chooses `defer` and states a focused question tied to the accepted requirement. Other deferrals stay gaps.

The correction starts from the original application revision. It receives the rejected test or source contract and both recorded review summaries as context. It stays bound to the same accepted specification checkpoint and requirement. The coordinator authenticates the original review pair before preparing the correction. A fresh independent pair reviews the changed artifact, then existing worker and adjudication rules apply. Original decisions remain in the ledger. A second request to revise ends in a gap. The correction consumes the session's existing budget and deadline. It grants no application edits or publication.

Verify with a model-free two-round replay, using the same reviewed assertion on buggy and conforming source. Exercise owner deferral, repeated revision requests, prevention of old approval reuse, staleness and resume. Run `scripts/test-dev tests/test_autonomy_audit.py`, `scripts/verify`, and `scripts/verify-worker` on the dedicated Linux worker. Record the exact revision and both completion gate outcomes with the change evidence.

Qualify the frozen engine separately in the Titanic v24 CLI trial. Reuse its exact source, scope, model, $2 cap and 1800-second limit. The prepared self-audit uses the same engine revision only after Titanic has converged as defined in [standalone convergence](standalone-convergence.md).

## Implementation evidence

Verified code revision `64361ea884e18c5f3f2acd96182b67f1e65eef8a`. Merge commit `518f6b6e21945d97ad7a121736183c8dc8425cd5` has the identical tree. The full record is the local `mentat-verification` Git note on each commit.

- `scripts/test-dev tests/test_autonomy_audit.py` passed 15 tests without model calls. The new two-round control fails on the previous controller.
- `scripts/verify` on macOS passed lint and the Claims Spec check, with **3,254 passed, 53 skipped** in 1,024.98 seconds. The first run failed one unchanged permissions fixture under umask `077`; the full rerun at umask `022` passed.
- `scripts/verify-worker` on the dedicated Linux aarch64 worker, from the exact Git archive, had **45 passed, zero skips** in 399.09 seconds.
- Independent product-code sign-off was not obtained. The owner waived it for PR #112.
- Qualification runs are recorded in [standalone convergence](standalone-convergence.md).
