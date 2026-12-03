# Verified bug regressions

Base revision `9be1fa55ed2025e8ed98e2c9b66f969f320de134`.

## Accepted behavior

| Audit finding | Behavior and regression |
| --- | --- |
| BUG-001 | An unconfigured suite with a standalone pytest function and a `unittest.TestCase` uses pytest and surfaces failures in either style. Cover both pytest filename conventions in real subdirectories under `tests/`, including directories outside unittest's package tree. Preserve legacy `test*.py` filenames and `load_tests` hooks. Existing explicit configuration and legacy import detection retain precedence. |
| BUG-002 | Prefer a literal Makefile `check` or `test` rule even when its declaration names multiple targets. Discovery reads rules without evaluating the Makefile. Global and target-specific assignments and recipe lines do not count as rules. |
| BUG-003 | A valid completed run with neither a snapshot nor an interrupted-prune directory consumes no snapshot bytes. Admission retains its report and state. Active, ambiguous, or partially pruned runs retain their conservative charge. |
| BUG-004 | Both protected-worker and release gates refuse skipped fixtures under colored or suppressed terminal summaries. A missing or unreadable structured test result fails the gate. Preserve the handling of expected failures and unsuccessful pytest invocations. |
| BUG-005 | Expired leases, resumed sessions, explicit failures, and aggregate admission use the same pinned `max_attempts`. Legacy rows without the pin keep the default of three. Preserve claim transactions and active-attempt fencing. |
| BUG-006 | Local metering compares exact billed token costs with the cap. A new call is refused at equality. Preserve JSON dollar fields and settlement of already in-flight calls. |
| BUG-007 | Scoped bridge comparisons recheck both manifest digests before returning and refuse a missing or changed record. Rechecking the manifest and receipt does not reread artifacts. Existing v1 response format is preserved. |
| BUG-008 | Conventional nested `unittest` packages under `tests/` are discovered. Discovery retains bounded reads, avoids linked directories, and preserves the explicit-command and missing-check paths. |

## Verification

Reproduce the eight failures on the base behavior with regression fixtures and
rerun them after the fixes. Run focused tests, independent review, `scripts/verify`,
and `scripts/verify-worker` on the dedicated Linux checker. Record the checked
revision and outcomes along with any unavailable prerequisites. Verify the hosted
syntax and whitespace check locally when working without a published branch.

## Implementation evidence

Verified code revision `11bb2af01e04df3cf5324af078e042756304356e`.

- Regression fixtures reproduced all eight reported defects on the base behavior. Independent review identified two compatibility gaps in the first implementation. Added fixtures exercised legacy unittest filenames and `load_tests` hooks, and terminal state after the final allowed job failure. The code, security, and data re-reviews found no unresolved actionable findings on the verified revision.
- Independent acceptance ran `UV_CACHE_DIR=/private/tmp/mentat-acceptance-uv-cache PYTHONDONTWRITEBYTECODE=1 uv run --locked --no-sync pytest -q -rs -n 0 -p no:cacheprovider tests/test_autonomy_state.py tests/test_bridge.py tests/test_check_discovery.py tests/test_local_command.py tests/test_verification_gates.py tests/test_evidence_comparison.py`, with **305 passed**. The same command with `tests/test_pricing.py tests/test_autonomy_policy.py` had **14 passed**.
- Native completion ran `UV_OFFLINE=true PYTHONDONTWRITEBYTECODE=1 RUFF_NO_CACHE=true PYTEST_XDIST_AUTO_NUM_WORKERS=6 PYTEST_ADDOPTS='--dist=worksteal --tb=short -r fEs -p no:cacheprovider' scripts/verify` with Hypothesis storage redirected outside the checkout. Ruff and the Claims Spec passed. Pytest reported **3,097 passed, 53 skipped** in 1,067.14 seconds. The skips cover Lean 4.31.0, Nano ID and Iceberg Go replay mirrors, and Linux-only checker fixtures.
- Protected Linux verification ran `scripts/verify-worker` on the dedicated aarch64 worker from `git archive 11bb2af01e04df3cf5324af078e042756304356e`. It used `/opt/mentat-tools/bin` and `/opt/mentat-tools/.venv/bin` on `PATH`, `UV_PROJECT_ENVIRONMENT=/opt/mentat-tools/.venv`, `PYTHONPATH` pointing to the archived `src`, `UV_OFFLINE=true`, `PYTHONDONTWRITEBYTECODE=1`, and `PYTEST_ADDOPTS='-p no:cacheprovider'`. **45 passed, zero skips** in 378.07 seconds. The new structured skip gate passed.
- `UV_OFFLINE=true PYTHONDONTWRITEBYTECODE=1 PATH="$PWD/.venv/bin:$PATH" scripts/check-autonomy-package` passed both installed artifact checks. Hosted-equivalent Python syntax and `git diff --check HEAD^1 HEAD` passed for all 161 tracked Python files. Shell syntax passed with `sh -n scripts/verify-worker` and `bash -n scripts/verify-release`.

## Follow-up branch review

Reviewed branch head `15c78c15a0c4fb0c201d12f5d4a8dfcfe9dac72d` against
`9be1fa55ed2025e8ed98e2c9b66f969f320de134`. The review reproduced two discovery
gaps. Default pytest suffix files and directories without `__init__.py` could
be missed, yielding a passing unittest-only check. Multi-target Make variable
assignments could also preempt a real check. The follow-up covers both pytest
layouts, preserves unittest package reachability, and filters target-specific
assignments while retaining inline recipes.

- The working-tree code and test delta from the reviewed head has SHA-256 `29b68819f10bff4198417a7a65e3dc6db8c60873cf05047ffc1005840199d2a4` from `git diff --binary -- src/mentat/check_discovery.py tests/test_check_discovery.py`.
- `PYTHONDONTWRITEBYTECODE=1 .venv/bin/python -B -m pytest -n 4 -p no:cacheprovider -q tests/test_check_discovery.py tests/test_local_command.py tests/test_pricing.py tests/test_autonomy_state.py tests/test_autonomy_policy.py tests/test_bridge.py tests/test_evidence_comparison.py tests/test_verification_gates.py` had **327 passed**. Independent acceptance reran `tests/test_check_discovery.py` with `-n 0` and had **73 passed**. Independent code and security reviews found no unresolved actionable findings on the follow-up.
- `scripts/verify-fast`, `.venv/bin/pyright --pythonpath "$PWD/.venv/bin/python" src/mentat/check_discovery.py`, shell syntax checks, hosted-equivalent Python syntax for 161 tracked files, local documentation links, and `git diff --check main` passed. The full completion results above apply to `11bb2af`, and the follow-up was checked at the ordinary review tier.
