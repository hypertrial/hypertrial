# Verification suite performance

## Scope

Reduce the time of the full native verification gate. Keep the existing test cases, documented prerequisite skips, protected Linux checker gate, and release gates. Compare changes with a six-worker work-stealing baseline at `49fa47ee6cf3320fbf26419f74b89fa001776d98`. Use approximately 12 minutes as the first native-gate performance target.

## Changes and invariants

- Provide an opt-in pytest timing report with test IDs, setup, call and teardown times, outcomes and skips, and per-worker runtime and peak memory. Write from the controller to a fresh local file. If writing the report fails after startup, report the incomplete file while preserving the pytest result. Keep timing flags out of nested pytest runs. Measure worker counts using the same full-suite selection, with a matching worker count for the before-and-after comparison.
- In correction endpoint validation, check every requirement and materialize each referenced specification path once per committed endpoint. Keep verified absence and full specification validation, including a requirement ID check for each record sharing a document.
- Use bounded Git object batches to verify and read related source-review files at a fixed commit. Each result binds a regular file's mode, object ID and bytes through verified commit, tree and blob objects. Preserve ordered results, optional-read failure isolation, and required-source failures. Keep all checks of saved prompts, manifests, revisions and policy at their existing boundaries. Scope reuse to one logical operation and one repository and commit.
- Seed an isolated, valid approval record through the normal evidence writer when a synthetic proof-campaign test begins after approval. Keep the CLI approval flow in the end-to-end CLI campaign test and direct tests of approval. Preserve ledger, checker and approval assertion coverage.

## Verification

Verify file identity and byte equivalence, missing paths, ordering, duplicate inputs, multiple commits, size limits and Git subprocess counts. Check cases with several requirements sharing a document, including a missing requirement ID. Run the existing correction, citation, source receipt, publication and proof suites. Validate timing artifacts in serial and multi-worker pytest sessions, including skip/failure handling and nested pytest invocation.

Record exact-revision Ruff, Claims Spec, native completion and protected Linux results. Record the full-suite timing profiles and worker-count comparisons with test totals and prerequisite skips. Keep elapsed time diagnostic and use subprocess-count assertions for regressions. Use the existing checker and release isolation. Run no replay provisioning as part of this change.

## Development test command

Use the installed development environment. With no arguments, `scripts/test-dev`
runs lint and claims through `scripts/verify-fast`, then runs the measured smoke
selection with four workers. The selection covers assurance, claims, Git I/O,
check discovery, autonomy policy and state, local reports, and pricing.

With one or more test files or node IDs, the command runs those selectors
serially and stops at the first failure. Relative selectors resolve from the
checkout containing the script, including when the caller exports `CDPATH`.
Either mode returns the failed check's exit status. A failed
lint or claims check stops the smoke run before pytest starts.

Exercise both command modes, selector quoting, and failure propagation.
Measure the default smoke command with a warm development environment.
Use the native and dedicated Linux gates for completion evidence.

## Implementation evidence

### Same-worker comparison

| Revision | Native workers | Elapsed | Pytest |
|---|---:|---:|---|
| `49fa47ee6cf3320fbf26419f74b89fa001776d98` | 6 | 964.29 s | 3,105 passed, 53 skips |
| `a8293ffb3b9863a636d04e6fc4afa0e90ad5e078` | 6 | 831.97 s | 3,113 passed, 53 skips |

Both runs used disposable local checkouts, Python 3.12.14 on macOS arm64, offline uv, pytest 9.2.0, xdist 3.8.0 with `--dist=worksteal`, disabled the pytest cache, and used separate temporary test and Hypothesis directories. The baseline ran `scripts/verify-fast` followed by the same pytest command as `scripts/verify`, with the timing plugin supplied outside the baseline checkout. The candidate ran the gate as documented in [CONTRIBUTING](../../CONTRIBUTING.md#measure-import-and-runtime-costs).

The six-worker gate saved 132.32 seconds (13.7%). Every original node ID had the same outcome, including the same prerequisite skip reasons. The eight additions passed. Aggregate test duration across workers fell from 5,654 to 4,798 seconds. The source-correction module's aggregate dropped by 17.6%, specification scope by 24.9%, final source review by 29.9%, and proof campaigns by 7.6%. Elapsed comparisons are single runs on this host.

Independent code and security reviewers found no actionable issues. Independent acceptance passed 94 targeted tests, the fast gate, shell syntax and whitespace checks, and nested pytest isolation in the timed native, worker and release wrappers. The PR records the worker-count comparison and complete gate outcomes for its final revision.

### Review follow-up

On the published revision `b84a0c6cb54dc6174a7ce51f6c58944c8d7217c6`, a 64-byte file limit allowed a test to pass but caused an `OSError` when the optional timing report flushed. The local follow-up catches report write and close failures, reports the incomplete artifact once, and preserves pytest's passing or failing result. Invalid report paths still fail at startup.

The review used `scripts/verify-fast` and the following focused run with an isolated temporary pytest directory and offline uv cache. All 71 cases passed.

```sh
uv run --locked --no-sync pytest -q -rs -n 4 -p no:cacheprovider --basetemp="$REVIEW_TMP/pytest" \
  tests/test_gitio.py tests/test_pytest_timing.py tests/test_verification_gates.py tests/test_static_checks.py \
  tests/test_autonomy_spec_scope.py::test_endpoint_reads_shared_spec_once_and_checks_each_requirement \
  tests/test_autonomy_final_sources.py::test_private_inputs_are_idempotent_and_content_addressed \
  tests/test_autonomy_final_sources.py::test_source_batch_admits_only_linked_support_and_proves_endpoints \
  tests/test_autonomy_final_sources.py::test_unavailable_required_support_fails_closed \
  tests/test_proof.py::test_prepare_check_recheck_bind_exact_inputs_with_synthetic_checker \
  tests/test_proof.py::test_cli_prepare_check_and_repeat_campaigns_recheck_formal_gate \
  tests/test_proof.py::test_recheck_writes_nothing_when_the_approval_is_revoked_after_pass_one
```

The published revision's native, protected Linux and hosted results are recorded in [PR #108](https://github.com/hypertrial/mentat/pull/108). Find the follow-up's completion evidence with `git notes --ref=mentat-verification show <revision>`.

### Development command evidence

The initial change was verified against `a7c233ab979b351a9df61c5dc1871c696a9df83e`.
The initial code and test delta had SHA-256
`e9d274c18438dcb014c36c108f654a5908be5b699350b226d7db1c34e0a193ea`,
computed from the binary Git diff for `tests/test_verification_gates.py`
followed by the new-file diff for `scripts/test-dev`.

- `/usr/bin/time -p scripts/test-dev` ran lint and claims, then passed all
  340 smoke tests. Two runs took 19.52 s and 6.78 s wall time on macOS with
  the installed development environment. The focused run
  `scripts/test-dev tests/test_check_discovery.py::test_imported_or_assigned_load_tests_hook_runs`
  passed both cases, and `scripts/test-dev tests/test_verification_gates.py`
  passed all 20 tests. A temporary two-case fixture returned exit 1 and
  stopped after its first failure. Independent review and verification passed.
- `UV_OFFLINE=true PIP_NO_INDEX=1 PYTHONDONTWRITEBYTECODE=1 RUFF_NO_CACHE=true
  PYTEST_XDIST_AUTO_NUM_WORKERS=8 PYTEST_ADDOPTS='--dist=worksteal --tb=short -r fEs -p no:cacheprovider'
  /usr/bin/time -p scripts/verify` passed on macOS in 793.79 s wall time.
  Pytest reported 3,138 passed and 53 skips for Lean 4.31.0, local Nano ID
  and Iceberg Go replay mirrors, or Linux-only fixtures. Timing and
  Hypothesis output went to temporary storage.
- `UV_OFFLINE=true PIP_NO_INDEX=1 PYTHONDONTWRITEBYTECODE=1
  PYTEST_ADDOPTS='-p no:cacheprovider' /usr/bin/time -p scripts/verify-worker`
  passed all 45 tests with zero skips on the dedicated Linux checker in
  469.27 s wall time. The worker used an archive of the base revision, the
  working-tree patch with SHA-256
  `aaae47b5dc6d74aa2b1ffb0a02e99ce1727ca0b0571f5cc73313a613a9e37537`,
  and the provisioned environment with archived `src` on `PYTHONPATH`.
- `sh -n scripts/test-dev`, tracked Python syntax, local documentation links,
  and `git diff --check` passed.

The working-tree review reproduced both command modes resolving through an
exported `CDPATH` and fixed checkout selection in the launcher and its child.
The four launcher cases failed before the fix. With a conflicting `CDPATH`
exported, `scripts/test-dev` passed lint, claims, and all 340 smoke tests, and
`scripts/test-dev tests/test_verification_gates.py` passed all 20 tests.
Shell syntax, tracked Python syntax, 23 local documentation link targets,
and `git diff --check` passed. The reviewed code and test delta has SHA-256
`07c728be6a440de0e574cb3c8fe7e70f5c9c13a00c9c3dafb94cb15a2bad5424`.
The full macOS and Linux results above cover the initial delta.
