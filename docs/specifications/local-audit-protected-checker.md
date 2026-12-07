# Preserve protected checker authority in local Audit

## Reproduction

A model-free `mentat check` preflight of Mentat `757ef97` selects the
mandatory `scripts/verify-worker` gate. The local trial policy pins the
packaged runtime profile without a trusted source revision. The protected
worker refuses with `trusted checker baseline is not pinned`, before running
any protected fixture. Local analysis (`mentat check`) uses the same policy initializer.

## Intended behavior

A local trial that requires the protected checker may pin the running
controller's own clean, matching Git source checkout and immutable revision.
The evaluated repository cannot supply that pin. The protected worker
continues comparing candidate checker inputs with the pinned controller
baseline and executes only that trusted baseline inside the protected unit.
An installed-only package, a dirty or mismatched controller, or a checkout
without verifiable Git provenance leaves the baseline unavailable.

Routine local Audits that do not require the protected checker retain their
packaged worker profile. Existing pinned policies are immutable. Use fresh
state when the trusted source pin changes. No local run acquires publication
or repair authority from the checker pin.

## Verification

- Reproduce the original failing preflight with a protected check selected.
- Test separate controller and target repositories, clean committed source,
  uncommitted changes, packaged-only operation, and existing policy reuse.
- Preserve the worker's existing checker input comparison and run the actual
  protected checker in the dedicated local worker against the matched pin.
- Run `scripts/verify` and `scripts/verify-worker` on the exact revision.

## Implementation evidence

Verified code revision `9fbe2d53f97f1cfaacdc638737e8570ce8419889`. The full record is the local `mentat-verification` Git note on that commit.

- The baseline local checker policy omitted trusted source provenance. The fixed standalone initializer pins the separate clean executing controller.
- The formal-gap and protected-policy tests had **71 passed** with the target source on `PYTHONPATH`.
- The actual `LocalWorker` protected command compared the target checker inputs to the pinned controller revision and ran all **45 protected fixtures with zero skips** in 590.43 seconds.
- `scripts/verify` and `scripts/verify-worker` on the exact revision passed, with the counts recorded in [the formal handoff evidence](local-audit-formal-handoff.md).
