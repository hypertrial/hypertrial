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

## Implementation evidence

The verified code revision is `d7c7445215780fcfee099e31d4f4ca99a964abc4`.
This evidence is recorded in a subsequent documentation-only commit.

| Gate | Command and result |
| --- | --- |
| Native completion | `UV_OFFLINE=1 PYTHONDONTWRITEBYTECODE=1 RUFF_NO_CACHE=true PYTEST_XDIST_AUTO_NUM_WORKERS=6 PYTEST_ADDOPTS='--dist=worksteal --tb=short -r fEs' scripts/verify`. Ruff and Claims Spec passed. **3,058 passed, 53 skipped** in 1,193.42 seconds. The skips cover Lean 4.31, upstream replay mirrors, and Linux-only checker fixtures. |
| Protected Linux | Archived the exact code revision into the dedicated arm64 worker and ran `scripts/verify-worker` with its prepared environment and archived `src` on `PYTHONPATH`. **45 passed, zero skips** in 486.43 seconds. |
| Wheel and sdist | `UV_OFFLINE=1 scripts/check-autonomy-package` with the checkout virtual environment on `PATH`. Both installed artifact checks passed. |
| Cockpit bridge | `MENTAT_BIN=<installed-wheel-executable> pnpm exec vitest run tests/unit/mentat-integration.test.ts` at Cockpit `559a8a7`. The failing baseline, repaired candidate, export, stale-candidate refusal, and acceptance workflow passed. Wheel SHA-256 `203256b9790164311df1fe852bf5984a4049fff08863096f4a8720eaf1419d23`. |
| Independent verification | `.venv/bin/python -m pytest -q -rs tests/test_local_command.py tests/test_local_report.py tests/test_boundaries.py tests/test_verifier_digest.py` passed **375** cases after the final retention change. Independent code, security, and SQLite semantic reviews found no unresolved actionable findings. |

An earlier native run on the same revision reported one connection reset in
the unchanged slow-client HTTP fixture. The fixture passed five consecutive
isolated repetitions and passed in the full rerun above.

Local regression fixtures at `3740da1` exercised the same performance code
as the verified revision. The 100-file source-context fixture produced the
same five included files and 95 omissions with **11 Git subprocesses** per
build, compared with 302 during the audit. Oversized Git fixtures with
10,000, 100,000, and 500,000 logical files refused with peak tracked Python
allocations of **0.65, 0.68, and 0.73 MiB**, respectively. Idle scheduler drains
read **zero full ledger snapshots** at 10, 100, and 300 completed jobs. Scoped
history with 128 retained runs read the selected 1 MiB artifact and **zero
unrelated artifact bytes**. These measurements describe the local fixtures.

## Follow-up branch review

Reviewed PR #107 at `efd6a3b25bd437d2e7b9d812b81ab6a91761eda5` against
`62476048d49b5a514f88dfc5dad94e58f189b86d`. The two snapshot regressions
reproduced on the original code. Local capture now opens selected files
without blocking on special files and stops on a destination write failure,
before starting analysis or replacing an existing report.

- `.venv/bin/python -B -m pytest -n 0 -p no:cacheprovider -q tests/test_local_command.py tests/test_local_report.py` passed **209** tests on the follow-up working tree.
- `.venv/bin/python -B -m pytest -n 0 -p no:cacheprovider -q tests/test_gitio.py tests/test_openspec.py tests/test_evidence_publication.py tests/test_bridge.py tests/test_autonomy_context_budget.py tests/test_autonomy_state.py tests/test_check_discovery.py` passed **221** tests.
- `UV_NO_CACHE=1 UV_OFFLINE=1 PYTHONDONTWRITEBYTECODE=1 RUFF_NO_CACHE=true scripts/verify-fast` passed Ruff and the Claims Spec check.
- `.venv/bin/pyright --pythonpath "$PWD/.venv/bin/python" src/mentat/local_command.py` passed.
- Independent filesystem review found no actionable issue in the follow-up.
- The [hosted check](https://github.com/hypertrial/mentat/actions/runs/47077062863/job/144150953993) covers the published PR head. The completion and protected-worker results above cover the earlier committed code revision.
