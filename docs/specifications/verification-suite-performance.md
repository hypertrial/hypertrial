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
