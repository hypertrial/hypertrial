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
