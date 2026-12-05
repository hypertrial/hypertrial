# Checkpoint verification in read-only Audit

Implements [the owner decision](../decisions/audit-verifies-latest-checkpoint.md).

## Failure

Configured checks and verification are queued only when both reviewers accept
a specification batch that leaves no path pending. Every other way mapping
ends queues nothing: an exhausted `generate_spec` job, the `context-stalled`
and `context-bound` gap returns after an accepted batch, a generator deferral
that makes no bounded progress, and the cost cap, which stops the session
during mapping. The session then ends `blocked` with no check evidence.

## Intended behavior

In a read-only local Audit (`autonomy_audit.enabled`), with at least one
accepted specification checkpoint in the session:

1. **Early stop.** When mapping ends by any of the four non-budget paths
   above, the controller queues the same work the final batch queues today,
   on the latest accepted checkpoint: the configured checks job when a check
   plan exists, then verification generation with that checkpoint's FAS.
2. **Mapping share.** After a batch is accepted with paths still pending, the
   controller queues another batch only while the mapping share remains. The
   share is spent when the metered cost has reached half the cost cap or half
   the session time has elapsed. When it is spent, the controller proceeds as
   in item 1 on the batch just accepted.
3. **Gap.** Each early stop records one gap finding that states the reason
   and how many tracked paths are not mapped. The session ends `blocked` with
   `gap_findings`, and the local report lists the gap.
4. The latest accepted checkpoint is the head of the last `fas_reviewed` event
   that `_review_composition` validates, as the checks job already requires.

## Invariants

- Checks and verification are queued at most once per session, and only on an
  accepted checkpoint. A rejected or unreviewed draft is never verified.
- With no accepted checkpoint, behavior is unchanged: nothing is queued.
- A run whose mapping finishes inside the share behaves exactly as before.
- Hosted sessions, repair trials and `--spec-surface` qualification keep
  their scheduling. A coordinator with no cost signal applies only the time
  half.
- The cost cap, its exit codes and its fail-closed metering are unchanged.
  The coordinator learns only whether the mapping share is spent.
- No validation or review rule is relaxed. Unexamined rows stay `unexamined`.
- No prompt text changes. Prompt literals moved out of `autonomy.py` to make
  room stay byte-identical.
- `src/mentat/autonomy.py` stays within its 240,000-byte limit.

## Regression surfaces

The `review_spec` accept branch and generator-deferral branch of `_advance`,
`_drain_transitions` for exhausted jobs, the checks-job guard, the session
status and `blocked_by` computation, `local_command._CostCap` and its wiring
to the coordinator, `local_report` gap projection, resume of a session that
already holds accepted checkpoints, and the documents that state the old rule.

## Verification

Model-free regressions, each failing before the change:

- An accepted first batch followed by an exhausted `generate_spec`: the checks
  run on the first batch's head, verification generation is queued with that
  head, one gap finding names the unmapped count, and the session is
  `blocked` with `gap_findings`.
- The mapping share spent after an accepted batch with paths pending: no
  further `generate_spec`, checks and verification on that head, one gap.
- The `context-bound` and `context-stalled` returns queue verification.
- Guards that pass before and after: no accepted checkpoint queues nothing; a
  run that finishes mapping inside the share is unchanged; a hosted session is
  unchanged; verification is not queued twice.
- The meter reports the share spent at half the cap and not before.

Then focused tests, `scripts/verify`, and `scripts/verify-worker` on the
dedicated Linux worker on the exact revision, recorded here. The fixed engine
is re-qualified as [standalone convergence](standalone-convergence.md)
requires: Titanic, then the self-audit, two paid runs approved 2026-12-05
under the $48 stop.
