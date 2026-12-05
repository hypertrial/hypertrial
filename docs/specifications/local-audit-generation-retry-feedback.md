# Validation feedback for specification generation retries

## Failure

In the diagnostic self-audit on engine `d59ce63`
([standalone convergence](standalone-convergence.md)), the third specification
batch failed all three attempts with `unexamined source cannot be marked
mapped`. Each attempt rewrote an existing claim that a mapped surface outside
the batch depends on. A retry receives the previous error only when it is
citation feedback, so attempts two and three had the same prompt and made the
same edit. The message names neither the surface nor the changed record, and
calls the surface unexamined when the cause is the changed record.

## Intended behavior

- When the controller rejects what a `generate_spec` attempt produced, by
  raising a validation error after the agent returned, the stored failed
  outcome is marked as controller validation feedback. The next attempt's
  prompt carries that error after `Previous generation attempt feedback: `, as
  citation feedback already does. A failure before the agent returned and a
  review-context capacity outcome are not marked.
- The linked-obligation error keeps its existing first words and then names
  the first offending surface path. When linked requirements or claims that
  existed in the accepted FAS changed, it tells the generator to leave them
  unchanged and lists their ids, at most five of each. When the attempt links
  new records to the surface, it tells the generator not to do so unless the
  surface is examined in the batch or marked a gap. Otherwise it names the
  path alone.

## Invariants

- Only text the controller wrote is forwarded. An agent result that carries
  the new marker is rejected, as it is for `citation_feedback`. A failed
  result returned by the agent backend is not forwarded.
- Forwarded text is bounded to 500 characters and JSON-escaped, so it adds one
  line to the prompt.
- Job kinds other than `generate_spec` keep their stored outcomes and prompts.
- Attempt limits, the exhausted-job finding, capacity retries and citation
  feedback are unchanged. No model call is added.
- No validation rule is relaxed. The same candidates are rejected as before.
- `src/mentat/autonomy.py` stays within its 240,000-byte limit.

## Regression surfaces

The job-result handling in the session loop, the agent-result guards in
`_execute`, the `generate_spec` prompt builder, the linked-obligation check,
and `tests/test_autonomy.py` where it matches the existing message.

## Verification

- A model-free regression: a first attempt that changes a claim linked to a
  mapped surface outside the batch is rejected with a message naming that
  surface and claim; the second attempt's prompt contains that message; a
  second attempt that leaves the claim unchanged is accepted. It fails before
  the change.
- A model-free regression: an agent result carrying the marker is rejected,
  and a failed result returned by the agent backend is not forwarded.
- Focused tests, `scripts/verify`, and `scripts/verify-worker` on the
  dedicated Linux worker on the exact revision. Record results here.
- This change alone is not expected to converge the self-audit. No paid run
  is part of it.

## Implementation evidence

Verified code revision `124c1fe6461c22f0445a9ba9bb7a8399f41225ec`. Later commits on the branch change documentation only.

- New regressions in `tests/test_autonomy.py`: `test_changed_claim_of_unexamined_mapped_surface_is_fed_back_to_generation_retry` and the forged-marker case of `test_only_controller_validation_feedback_is_forwarded_to_generation_retry` fail on the previous controller and pass after. `test_failure_before_agent_runs_is_not_fed_back_to_generation_retry` fails on the first implementation, which marked every error, and passes after. `test_generation_feedback_is_forwarded_as_one_bounded_line`, `test_mapping_error_names_only_changed_existing_linked_records` and the backend-failure case are guards.
- Native completion ran `UV_OFFLINE=true PIP_NO_INDEX=1 PYTHONDONTWRITEBYTECODE=1 RUFF_NO_CACHE=true PYTEST_XDIST_AUTO_NUM_WORKERS=6 PYTEST_ADDOPTS='--dist=worksteal --tb=short -r fEs -p no:cacheprovider' scripts/verify` at umask `022` with Hypothesis storage outside the checkout. Ruff and the Claims Spec check passed. Pytest reported **3,267 passed, 53 skipped** in 1,321.43 seconds. The skips are the Linux checker, Lean and local replay mirrors.
- The same command on the preceding revision `93a26eb` failed one test: pyright rejected assigning the marker into the string-valued outcome. `124c1fe` builds the marked outcome in one expression and changes nothing else.
- Protected Linux verification ran `scripts/verify-worker` on the dedicated aarch64 worker `mentat-autonomy` from `git archive 124c1fe`, with the same environment as recorded in [inherited inventory gaps](local-audit-inherited-inventory.md). **45 passed, zero skips** in 173.56 seconds.
- `src/mentat/autonomy.py` is 239,188 bytes against its 240,000-byte limit.
- Two independent review rounds. The first found that every error in a generation job was marked, including ones raised before the agent ran, capacity outcomes, and a worktree error that carries Git stderr and a host path. That was fixed and retested. The second found no blocking defect.
- No paid run was made. Whether the self-audit's third batch now succeeds is untested.

## Known limitations

Found by the second review and not fixed here:

- A failure to read the committed FAS after the agent returned is still marked, so the retry is told its output was rejected when the cause is controller state.
- Records added in the attempt are described but not listed by id.
- The 500-character bound applies before JSON escaping, and with many changed ids it can cut the id list. The instruction comes first and always survives.
- Unrelated and older: the exhausted-job finding is written before the stale-lease check, so a superseded attempt at the attempt limit can leave a finding.
