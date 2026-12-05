# Audit verifies the latest accepted checkpoint

Status: decided by the owner on 2026-12-05. Implementation is specified in
[checkpoint verification](../specifications/local-audit-checkpoint-verification.md).

## Decision

- In a read-only local Audit, when specification mapping stops before every
  tracked path is examined, the controller runs the configured checks and
  verification on the latest accepted specification checkpoint. The paths
  that were not examined are recorded as a gap.
- Mapping stops early when a specification generation job exhausts its
  attempts, when a context limit prevents further batches, or when the mapping
  share of the session budget is spent.
- The mapping share is half the cost cap and half the session time. The rest
  is reserved for checks and verification. The share is a fixed rule, not an
  option.
- This supersedes the earlier rule that checks follow only the final
  specification batch (`docs/autonomy.md`,
  [configured verification](../specifications/audit-configured-verification.md)).

## Rationale

The self-audit of this repository on engine `d59ce63` spent its whole $2 cap
mapping 21 of 376 paths and produced no check evidence
([standalone convergence](../specifications/standalone-convergence.md)). One
mapping cycle cost about $0.34 and admitted 16 to 57 files, so any repository
past roughly a hundred files had the same outcome at the default cap. Evidence
on a partial, reviewed specification with a stated gap is more useful than no
evidence. A session with a gap already ends `blocked`
([formal gaps](formal-gaps-are-recorded-not-deferred.md)), so the partial
result cannot be read as complete.

Alternatives rejected: a higher cap for large repositories, which leaves the
default run without evidence and can still end before checks; and a scope
option for `mentat check`, which is a larger change and audits only part of
the repository.

## Limits

- Verification covers only the requirements and claims of the checkpoint.
  Unexamined source can hold defects the run does not see.
- A repository whose first batch is never accepted still gets no checks.
- Half is a guess from two runs. Revisit it when more runs are recorded.
