# December 2026 audit remediation

Implement all nine ranked findings in one PR based on
`62476048d49b5a514f88dfc5dad94e58f189b86d`.

## Intended behavior and invariants

- **TD-01:** Project loading checks the classified verifier sources against
  their identity captured before verifier modules load. Hash the checked
  bytes into the existing fingerprint. Refuse drift with a restart
  diagnostic. Preserve presentation exclusions and existing tool checks.
- **TD-02:** Recognize native pytest configuration in `pyproject.toml`,
  `pytest.toml`, and `.pytest.toml`. Preserve safe reads, explicit workspace
  and Makefile precedence, and legacy pytest detection.
- **TD-03:** Bind report HEAD and dirty status to snapshot capture. Refuse
  observable checkout, index, path selection, or selected-file drift during
  capture before starting analysis. Later edits must not affect attribution.
- **TD-04:** Sync published record directory entries before acknowledging
  them. Make the receipt and complete evidence bundle durable in publication
  order. Keep operation reservation and cancellation durable. Recover under
  existing locks without replaying work or acknowledging an uncertain write.
- **PERF-01:** Batch verified optional source reads, up to 16 blobs per
  batch, while preserving prompt content, order, inclusion and omission
  decisions, provenance, and per-file fault isolation.
- **PERF-02:** Enforce listing limits as Git emits records. Project trees
  retain their 4,096-file and 8,192-tree limits. Bound listing bytes at 32
  MiB and preserve candidate root exclusions and Git integrity checks.
  OpenSpec retains a 4,096-spec limit and permits up to 16,384 non-tree
  entries. Refuse an over-capacity listing before emitting draft claims.
- **PERF-03:** Avoid full snapshots on scheduler drains. Read ready source
  passes using their bound job, decision, evidence, and session records.
  Preserve record order, stale handling, and authoritative transaction checks.
- **PERF-04:** Receipt-check manifest metadata before hashing artifacts for
  scoped history. Skip unrelated bundles and fully validate every selected
  result. Preserve v1 wire shape, ordering, and result cap.
- **PERF-05:** Bound local capture at 256 MiB and 16,384 selected entries.
  Admission reserves 640 MiB of a 2 GiB managed snapshot budget per
  repository. Auto-prune only eligible snapshots created under this policy.
  Protect legacy and pinned snapshots, active or unresolved runs, and the
  snapshots referenced by the latest reports. Preserve session state and
  run reports. Offer `--keep-snapshot` on both local analysis entrypoints.
  Refuse overflow before model calls.

Existing Cockpit v1, local report v1, stored evidence and SQLite formats
remain compatible. An installed verifier update requires a bridge restart
and renewed approvals. Existing run directories are outside automatic cleanup.

## Regression surfaces and verification

Cover startup source drift, discovery precedence and the mixed test suite,
capture races and cleanup, quota and replay pins, oversized Git paths and
early child cleanup, source-context parity and batch counts, ready/idle
source cycles and restart, bridge durability failures and legacy history.
Use bounded local fixtures to compare subprocess counts, peak allocation,
ledger reads and artifact bytes. Record exact revision, commands and results.

Run focused checks, `scripts/verify-fast`, `scripts/verify`,
`scripts/check-autonomy-package`, and a Cockpit v1 smoke test. Run
`scripts/verify-worker` on the dedicated Linux worker with zero skips.
Require independent code, security, SQLite and final acceptance reviews.
Refresh the recorded evidence after material fixes and leave the PR unmerged
while any required gate is pending.
