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

1. **Early stop.** When a `generate_spec` or `review_spec` transition has been
   handled and specification work has ended without verification being queued
   for the latest accepted checkpoint, the controller queues the same work the
   final batch queues: the configured checks job when a check plan exists,
   then verification generation with that checkpoint's FAS. This covers an
   exhausted generation job, a deferral without bounded progress, the
   `context-stalled` and `context-bound` returns, reviewers that defer or
   reject a later batch, and any other end of mapping.
2. **Mapping share.** After a batch is accepted with paths pending, or a
   generator deferral would queue a continuation, the controller queues
   another batch only while the mapping share remains. The share is spent when
   the metered cost has reached half the cost cap or half the session time has
   elapsed. When it is spent, the controller stops as in item 1. With no
   accepted checkpoint a deferral continuation is still queued, since stopping
   would leave nothing to verify.
3. **Waiting.** An early stop does nothing while another `generate_spec` or
   `review_spec` job is queued, running or awaiting its transition, or while
   owner feedback is pending. The remaining work reaches its own end.
4. **Gap.** An early stop records one gap finding per checkpoint that states
   the reason and how many tracked paths are not mapped. The session ends
   `blocked` with `gap_findings`, and the local report lists the gap.
5. **Checkpoint.** The latest accepted checkpoint is the head of the last
   `fas_reviewed` event. If `_review_composition` does not validate it, the
   controller queues nothing and records one finding that the checkpoint
   could not be validated.

   A source correction that blocks ends its cycle, and the block fences the head it
   targeted. A continuation chunk (chunk, no round) that makes no change does not block
   its cycle; it is reviewed like any batch. The early stop queues the configured checks
   on the accepted checkpoint only when the head is unfenced and the stopping job has no
   source cycle (`autonomy_audit.checks_admitted`). A fenced head takes no checks and no
   verification, including a head fenced by a blocked cycle. A blocked cycle's stop on a
   checkpoint it did not fence, or on a checkpoint held by an unresolved correction,
   records a gap finding and queues nothing. The fence still refuses other jobs on that head that carry a
   source cycle or target it, except allowlisted kinds without a cycle (`enqueue_job`),
   and `review_fix`, `adjudicate_*` and `investigate_defect` transitions are not staled
   by the fence (`source_transition_ready`). Both exemptions predate this rule.

## Invariants

- The final-batch path is unchanged: every accepted final batch queues checks
  and verification on its head, unless the head is fenced. A fenced final-batch head records a gap finding and
  queues nothing, the same as a fenced early stop.
- An early stop is idempotent per checkpoint. It queues nothing while live
  verification exists for that head. Verification that went stale, failed or
  exhausted does not count, so a later stop can queue it again.
- Only an accepted, validated checkpoint is verified. A rejected or unreviewed
  draft never is.
- With no accepted checkpoint, behavior is unchanged: nothing is queued.
- Hosted sessions, repair trials and `--spec-surface` qualification keep
  their scheduling and record no new events or payload keys. A coordinator
  with no cost signal applies only the time half.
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

## Implementation evidence

Verified code revision `18aa76e3d4dafad87023b46916b052274bcc51e8`. Later commits on the branch change documentation only.

- Regressions in `tests/test_autonomy_audit.py` that fail before their change and pass after: an exhausted batch after an accepted one; the mapping share spent by cost and by time; the `context-bound` and `context-stalled` returns; the share on a deferral continuation; reviewers deferring a later batch; an early stop waiting for other specification work and for owner feedback; a final batch after an early stop; re-queue of stale verification; and the unvalidated checkpoint. Guards that pass on both sides cover no accepted checkpoint, mapping inside the share, and hosted sessions (`tests/test_autonomy.py`). `tests/test_local_command.py` pins the meter at exactly half the cap, and `tests/test_autonomy_state.py` pins which verification jobs count as live.
- The prompt move was checked by rendering `Coordinator._prompt` for 1,584 combinations of trial type, job kind, loop and payload before and after. All outputs were byte-identical.
- Native completion ran `UV_OFFLINE=true PIP_NO_INDEX=1 PYTHONDONTWRITEBYTECODE=1 RUFF_NO_CACHE=true PYTEST_XDIST_AUTO_NUM_WORKERS=6 PYTEST_ADDOPTS='--dist=worksteal --tb=short -r fEs -p no:cacheprovider' scripts/verify` at umask `022` with Hypothesis storage outside the checkout. Ruff and the Claims Spec check passed. Pytest reported **3,287 passed, 53 skipped** in 927.63 seconds. The skips are the Linux checker, Lean and local replay mirrors.
- The same command on the preceding revision `bcce0d8` failed one static check, which rejects reaching a private name in another module. `18aa76e` renames `autonomy_audit._checkpoint` to `latest_checkpoint` and changes nothing else.
- Protected Linux verification ran `scripts/verify-worker` on the dedicated aarch64 worker `mentat-autonomy` from `git archive 18aa76e`, with the environment recorded in [inherited inventory gaps](local-audit-inherited-inventory.md). **45 passed, zero skips** in 172.22 seconds.
- `src/mentat/autonomy.py` is 226,398 bytes against its 240,000-byte limit (measured with `wc -c` on this revision; the earlier 239,940 figure was measured at 18aa76e; 228,866 at 66ed0ac, the base of this change, and 226,195 at a6a7c4d).
- Three independent review rounds. The first found that a session-wide once-only guard left a later final checkpoint unverified. The second found that an early stop could fire just before pending owner feedback became specification work. Both led to the per-checkpoint design above and were retested. The third found no blocking defect.
- Paid re-qualification is recorded in [standalone convergence](standalone-convergence.md).

## Known limitations

Found in review and not fixed here:

- Owner feedback after an early stop starts from the session base, so its checkpoint is a sibling of the verified one. The engine does not validate a sibling, so that checkpoint gets the unvalidated finding and no verification.
- The mapping share is checked between batches. Revise rounds inside one batch are not limited by it and can use part of the reserve. The cost cap still applies.
- A correction opened by the final source review after an early stop is not seen by the early-stop gate while its cycle is active; an active cycle's head is still under correction. The final-batch path behaves the same way.
- Checks are queued together with verification. When verification is queued again for a head, its checks run again even if they passed. A stop and the final path on one identical head queue verification twice.
- A crash between queuing verification and writing the gap loses the gap. Queued specification jobs left at the deadline, and a specification job whose lease expires at its attempt limit, produce no early stop. After an exception in a transition the gap states the generic reason.
- A checkpoint written by an earlier engine has no review chain recorded and cannot be verified by an early stop. Sessions restart on an engine change, so this needs a resumed session across versions.
