# Preserve protected checker authority in local Audit

## Reproduction

A model-free `mentat check` preflight of Mentat `757ef97` selects the
mandatory `scripts/verify-worker` gate. The local trial policy pins the
packaged runtime profile without a trusted source revision. The protected
worker refuses with `trusted checker baseline is not pinned`, before running
any protected fixture. `trial-run` uses the same policy initializer.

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
