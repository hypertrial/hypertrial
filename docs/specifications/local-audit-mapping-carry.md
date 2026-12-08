# Mapping-only carry of the reviewed FAS

## Failure

A Run Again carries the newest reviewed FAS forward into the next run. The carried file used to be the checkpoint's whole
FAS, observations included. In a benchmark of planted defects, two blind cases were missed for the same reason. An earlier
run had recorded an observation that the planted defect contradicted, so the next run's reviewers asked for a revision.
The correction scope forbade FAS edits, so the component stayed unmapped. An unmapped component capped its obligations at
`incomplete`, even when the registered witness fired, and in one case no native check ran at all. The observation was a
judgement about the code at that time, and it outlived the code it described.

## Decision

Only file mappings are carried. A mapping is a surface row that the reviewed FAS made `mapped` to a requirement. Claims,
notes and the other observations are never carried.

## Carry

`audit_run._carry(path, repo, base, checkpoint)` writes `reviewed/` with a version 2 manifest. Each file is named by its sha256.
- The requirements and the specs they cite are read from the base revision, byte for byte. `.mentat/fas.json` is rebuilt
  from them with `claims` empty.
- A checkpoint surface that is `mapped` keeps its requirement IDs that are in the base. Every other surface, and any mapped
  surface left with no base ID, becomes `unexamined` with no IDs.
- Requirement revisions made during the run are not carried. The base requirements are the ones that were approved.
- A version 1 manifest is never carried. `campaign.newest_reviewed` ignores it, so a cohort with no version 2 member falls back
  to origin `approved`. Nothing is migrated.
- A Run Again whose carried manifest is version 1, for example one queued before this change, is refused with the owner
  mismatch error. Its observations are never overlaid.

## Backstop

A mapping gap cannot hide a native violation. In `audit_scope.composition_report`, an obligation whose witness fired is
`violation` when its only gap is `unmapped_paths`. Any other gap, such as an unestablished requirement, an unestablished
dependency or an absent check, still makes it `incomplete`. A healthy run has no fired witness and is graded as before.

## Validation

The carried FAS validates by construction against its carried specs. `validate_specification` accepts it when the
requirements and spec files are in the repository, and the test for this asserts it.

## Operation

Carries made before this change are version 1 and are not reused. A new reviewed carry needs a fresh run under a new
Gate A approval. Cohorts built from runs that have no version 2 carry use origin `approved`.
