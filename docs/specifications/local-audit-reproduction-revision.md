# One correction for an Audit reproduction

In a read-only local Audit, a pair reviewing a proposed reproduction can request one correction for a defect in the test or source contract. At least one reviewer must choose `revise`, and both reviewers must choose `accept` or `revise`. A reviewer who needs an owner decision chooses `defer` and states a focused question tied to the accepted requirement. Other deferrals stay gaps.

The correction starts from the original application revision. It receives the rejected test or source contract and both recorded review summaries as context. It stays bound to the same accepted specification checkpoint and requirement. The coordinator authenticates the original review pair before preparing the correction. A fresh independent pair reviews the changed artifact, then existing worker and adjudication rules apply. Original decisions remain in the ledger. A second request to revise ends in a gap. The correction consumes the session's existing budget and deadline. It grants no application edits or publication.

Verify with a model-free two-round replay, using the same reviewed assertion on buggy and conforming source. Exercise owner deferral, repeated revision requests, prevention of old approval reuse, staleness and resume. Run `scripts/test-dev tests/test_autonomy_audit.py`, `scripts/verify`, and `scripts/verify-worker` on the dedicated Linux worker. Record the exact revision and both completion gate outcomes with the change evidence.

Qualify the frozen engine separately in the Titanic v24 CLI trial. Reuse its exact source, scope, model, $2 cap and 1800-second limit. The prepared self-audit uses the same engine revision only after Titanic has an accepted specification, completed verification and recorded findings.
