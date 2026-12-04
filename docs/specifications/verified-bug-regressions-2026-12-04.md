# Verified bug regressions from the December 4 audit

The read-only audit used Mentat `cf083fe8b69d92ecaa5b162bb4822e158cf10101`.

## Bounded retry for failed autonomous commands

A nonzero Git command during job execution enters the existing bounded job
retry and failure path. The controller releases the failed attempt instead of
leaving a running job leased until the session deadline. Retry only ordinary
command failures. Preserve timeout, cancellation, and uncertain remote-write
handling. Exercise a transient Git failure followed by recovery and persistent
failure through the pinned attempt limit with fake adapters.

## Retain recognized owner answers across Audit sessions

Each Audit starts a fresh session. Retain the previous question records needed
to recognize answers already read from the owner's intent file, even when the
current report has no corresponding question. Retain the records from the
report the run read when it recognized the answers. An overlapping Audit can
replace the cache before this run writes its own report. Keep these records in
the private last-report cache. Leave the current report's questions and
delivered answer evidence scoped to the current session. Preserve the
existing no-session recovery and unknown-answer checks. Exercise delivered and
undelivered answers when the next report omits the prior question, with and
without an intervening report write. If the run never starts a session,
its private cache keeps the intervening report's questions and recognized
questions that are still awaiting delivery.

## Classify skipped Polaris native tests as incomplete

The native pytest launcher needs an executed result. A test skipped during
collection or execution, including an expected failure, leaves that check
incomplete. Keep the existing pass and assertion-violation classification for
fully executed runs. The result remains advisory where the live oracle owns
the verdict. Exercise the embedded launcher with passing, failing, skipped,
and mixed test outcomes without Docker or external repositories.

## Verification

Reproduce the three failures on the audited revision. Run focused regression
and adjacent contract tests, then `scripts/verify` and the protected Linux gate
`scripts/verify-worker` on the exact fix revision. Record the results and any
unavailable prerequisites.
