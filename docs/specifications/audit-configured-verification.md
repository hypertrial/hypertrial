# Configured verification in read-only Audit

## Intended behavior

Once both reviewers accept the final specification batch in a read-only local
Audit, the controller queues the configured native checks on that exact Git
revision. This job is independent of verification generation, so even a
generator deferral leaves executable evidence when the worker is available.
It uses the same pinned commands, worker, tool evidence and session deadline as
the proposal checks. A failed or unavailable check leaves a visible gap.

The verification generator names missing claim proof coverage and can propose
additional executable tests. The specification generator and its independent
reviewers retain ownership of formal contracts. Missing claim proof coverage
alone is a reason to report a gap and proceed with verification generation.
Unresolved intent, suspected defects and missing capabilities needed by the
verification itself still justify deferral.

## Invariants

- Run only controller-configured native commands in the standalone job, on
  the accepted specification commit. Preserve the session base and worker's
  exact revision in the evidence. Deduplicate commands within that check plan.
- Keep accepted-specification evidence separate from candidate gates. The
  normal proposal path still checks its own candidate and requires independent
  review. A passing native check cannot change a claim's formal status.
- Keep generator deferrals and discard their changes and command requests.
  Preserve the protected worker and existing configuration trust boundaries.
  Hosted runs, repair trials, and single-surface qualification keep their
  existing scheduling and generator instructions.

## Acceptance and verification

- Replay a synthetic Audit with a reviewed claim that has no formal contract.
  Script a generator deferral with a command and proposed artifact, then prove
  that only the configured suite runs against the accepted commit. Check the
  stored evidence, unresolved claim, terminal blockers, and unchanged source.
- Repeat with a failing configured suite and verify that the negative result
  remains visible without accepting the deferred proposal. Check the ordinary
  Audit proposal route still reaches its independent reviewers.
- Run `scripts/verify` and the protected Linux `scripts/verify-worker` on the
  exact Mentat revision. Record the results against that revision.
- Rerun the pinned application trial through the CLI. Require in-session worker
  evidence for its configured suite and retain any unresolved formal gaps.

## Reproduction

The model-free regression is
`tests/test_autonomy_audit.py::test_configured_checks_run_on_accepted_spec_despite_generator_deferral`.
On `cb532de`, both the passing and failing suite fixtures made zero worker
calls after the specification was accepted and the generator deferred. The
regression also exercises a result for the wrong worker revision and an
unavailable worker, both of which leave inconclusive evidence.
