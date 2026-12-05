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

- When the controller rejects a `generate_spec` attempt by raising a
  validation error, the stored failed outcome is marked as controller
  validation feedback. The next attempt's prompt carries that error after
  `Previous generation attempt feedback: `, as citation feedback already does.
- The linked-obligation error keeps its existing first words and then names
  the first offending surface path and the ids of its linked requirements and
  claims that differ from the accepted FAS, and tells the generator to leave
  them unchanged. When no linked record differs it names the path alone.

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
