# Reviewed source contracts in standalone Audit

## Reproduction

A clean CLI replay on Mentat `757ef97` reached two independent specification
acceptances on the pinned trial input. Its accepted specification recorded four
claims but zero `formal_contract` fields. The specification generator owned the
FAS yet its prompt listed the other claim fields without describing the source
contract shape. Verification generation kept its separate artifact authority.

## Intended behavior

Read-only local Audit tells the specification generator to look for a meaningful,
source-backed obligation on an included small top-level pure Python function
within the existing verifier's language. If there is a supported match, express
the exact function, input domain and postcondition in the reviewed claim's
`formal_contract`. Use real source and an eligible requirement. Report other
claims at their actual assurance status. Preserve unsupported and unattempted
scope and never fabricate a proof, obligation, or extra suite requirement to meet
an obligation count.

Independent specification reviewers assess the contract's source correspondence,
domain, assumptions and postcondition. The controller alone runs the checks and
derives proof status after acceptance. Verification generation remains unable to
change CAS/FAS. Existing hosted, repair and surface qualification prompts keep
their current behavior.

## Verification

- Exercise real local spec-generation and reviewer prompt inputs without a model.
  Verify exact formal contract fields, scope-aware instructions, and separation
  from verification generation and non-Audit flows.
- Replay a reviewed claim with the existing source verifier; retain a concrete
  counterexample for the deliberately wrong companion claim. Leave unsupported
  coverage explicit and preserve independent native checks.
- Re-run the pinned CLI trial in fresh state and retain the accepted spec, exact
  worker results, verified claim status, genuine blockers, and spend.

## Implementation evidence

Verified code revision `9fbe2d53f97f1cfaacdc638737e8570ce8419889`, against baseline `757ef971175164f688256b07b9de94602991bf83`. The full record is the local `mentat-verification` Git note on that commit.

- The proof-source handoff regression suite had **38 passed** and the formal-gap and protected-policy tests had **71 passed**, both without provider calls.
- The isolated source verifier proved a linked assertion on the exact integer domain and returned a concrete counterexample for a deliberately stronger assertion.
- The fresh-state CLI rerun on the pinned application accepted a specification with one formal contract, passed the configured 63 tests, and proved that contract within scope. The other claim stayed unsupported. Spend was $1.030186 across 12 calls.
- `scripts/verify` on macOS had **3,250 passed, 53 skipped** in 1,113.07 seconds, on a retry with six workers after one unchanged timing test exceeded 30 seconds under load.
- `scripts/verify-worker` on the dedicated Linux aarch64 worker, from the exact Git archive, had **45 passed, zero skips** in 418.94 seconds.
