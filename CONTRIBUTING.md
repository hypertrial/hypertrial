# Contributing to Mentat

Use Python 3.12, uv, Git, and Node.js 26.10.0. Duke, in `duke/`, needs Node.js 24 or later and the pnpm version pinned in `duke/package.json`; the gates install its dependencies. Run the full gate from the checkout before every push; the required CI check does not run it.

```sh
uv sync --locked --extra polaris
scripts/verify
```

`make help` lists the Make targets that wrap these commands. Mentat is at the root; Duke is in `duke/` with its own [AGENTS.md](duke/AGENTS.md). In a source checkout Duke runs against the Mentat built from this checkout, so there is no committed Mentat pin to update; a release records the Mentat identity in its manifest.

Changes to the five checker inputs (`src/mentat/proof_checker.py`, `src/mentat/proof_lean.py`, `src/mentat/canonical.py`, `tests/test_proof_checker.py` and `tests/conftest.py`) also require the real
protected Linux checker gate on the dedicated local worker. Those changes are
blocked until the Lean checker moves into the Docker runner (milestone M11).
Other changes do not need this gate. After provisioning that worker as described in
[the checker setup](docs/proofs.md#environment-and-contract), run this command
inside its trusted verification environment:

```sh
scripts/verify-worker
```

`scripts/verify-docker` is required for changes to the worker, runner, Colima and runtime code (`worker_docker.py`, `runner.py`, `colima.py`, `image.py`, `autonomy_runtime.py`). It runs the docker-marked tests against the running runner, then Duke's Docker integration test (`duke/tests/unit/mentat-integration.test.ts`, enabled by `DUKE_DOCKER_TESTS=1`); `scripts/verify` skips them. Run it from the checkout while the runner is running:

```sh
scripts/verify-docker
```

The worker gate sets `MENTAT_REQUIRE_PROOF_CHECKER=1`, runs the real checker fixtures,
and rejects skipped tests. The worker and release gates read pytest's structured
test results. An absent or invalid report fails the gate, and expected failures
retain pytest's xfail handling. For those five files, the protected Linux gate is required alongside
the macOS `scripts/verify` run.
If a worker or prerequisite is unavailable, record the check as incomplete and
leave the PR unmerged. Include both local gate results and their exact revision
in the PR. The full no-skip upstream replay matrix remains a pre-release gate.

`scripts/verify` runs ruff, the claims check, the Mentat test suite, then `duke/scripts/verify` (Duke typecheck, vitest, build and Playwright). Mentat tests run in parallel by default (`addopts` in `pyproject.toml`); add `-n 0` to a `pytest` command for a serial run. `scripts/verify-fast` runs the Mentat lint and claims check, then Duke's typecheck and vitest. `scripts/verify-docker` runs the Mentat Docker-runner tests and Duke's Docker integration test, as described above.

The gate also lints with ruff's bugbear (`B`) and pyupgrade (`UP`) groups and type-checks `src/mentat` with pyright in basic mode (`showcases/` is excluded for now). `tests/test_static_checks.py` runs pyright once; pyright and its Node engine come from the `dev` group (`pyright[nodejs]`), so the check runs offline after `uv sync`. Keep `# noqa` and `# pyright: ignore[rule]` comments narrow, naming the rule, with a short reason. Pyright reports stale ignores as errors.

Expect the Lean tests and the opt-in Nano ID and Iceberg Go upstream replays to skip when their prerequisites are absent, and the real proof-checker fixtures to skip outside Linux.

The **Mentat checks** job parses tracked Python files and checks the changed
commit's whitespace. The **Duke checks** job installs Duke's pnpm workspace with
the frozen lockfile, then runs typecheck, vitest and build; Playwright runs only in
the local gate. GitHub requires the Mentat job for contributors. Repository
administrators can bypass it for a manual push to Mentat's `main`. The local
gates provide the test results. Record their exact-revision outcomes in the PR
or implementation evidence, including any gates still pending at publication.

Before release, run `scripts/verify-release` on both Linux and Apple Silicon
macOS. It checks the complete applicable suite without skips, builds both
artifacts, and verifies their contents and installed behavior. Install Python
3.12, uv, Node.js 26.10.0, Go 1.26.3, Lean 4.31.0, and the local replay
mirrors first, then set `MENTAT_NANOID_SOURCE` and
`MENTAT_ICEBERG_GO_SOURCE` to their absolute paths. For example:

```sh
git clone --mirror https://github.com/ai/nanoid.git /absolute/path/nanoid.git
git clone --mirror https://github.com/apache/iceberg-go.git /absolute/path/iceberg-go.git
export MENTAT_NANOID_SOURCE=/absolute/path/nanoid.git
export MENTAT_ICEBERG_GO_SOURCE=/absolute/path/iceberg-go.git
scripts/verify-release
```

The Lean 4.31.0 release archive SHA-256 pins are
`07a633cc8d9151cbc08825ea4cdda50d4b02a2c9cb852c0131b13046f49cad7f`
for Linux and `264105500c8abdf37b68ffe03390a783ed259807807222698da8dd92d6ce0a27`
for Apple Silicon macOS. Verify the archive before installing it. On Linux,
install the protected proof checker separately with `bash scripts/install-proof-checker`;
the release command requires the real checker and fails if it is unavailable. It
does not provision the checker or use sudo. On macOS the Linux-only checker
tests are excluded; all remaining tests must run without skips.

To print and verify the pinned checker tree digest, run the installer and then:

```sh
python3 -I -c 'import platform, sys; sys.path.insert(0, "src"); from mentat import proof_checker; print(platform.machine(), proof_checker._toolchain_digest()); proof_checker._pinned_toolchain_digest()'
```

Run it on each supported Linux architecture when updating the toolchain pin.

Open a focused pull request with the behavior change, its reproduction, and the
checks you ran. When claim text or check associations change, regenerate and
commit the Claims Spec with the contract.

```sh
uv run --locked mentat claims render --repo .
```

Classify each new top-level `src/mentat` module as a verifier or presentation module in `src/mentat/project.py`; Commands that load a project refuse to run, and the tests fail, until you do. Packages other than `showcases/` are refused.

## Fast development checks

After setting up the development environment, run `scripts/test-dev` while
editing. It runs `scripts/verify-fast` (lint, the Claims Spec check, and Duke's
typecheck and unit tests), then a smoke suite with four pytest workers.

```sh
scripts/test-dev
scripts/test-dev tests/test_gitio.py
scripts/test-dev tests/test_check_discovery.py::test_imported_or_assigned_load_tests_hook_runs
```

Pass one or more test files or node IDs to run only those tests, serially
and stopping at the first failure. Relative paths start at the root of the
checkout containing the script. Before pushing, run `scripts/verify` and the
[required Linux gate](docs/proofs.md#environment-and-contract).

## Measure import and runtime costs

To profile a required verification run, choose a fresh report path:

```sh
TIMING_DIR=$(mktemp -d)
MENTAT_TEST_TIMINGS="$TIMING_DIR/native.jsonl" \
  PYTEST_XDIST_AUTO_NUM_WORKERS=6 PYTEST_ADDOPTS=--dist=worksteal scripts/verify
```

`scripts/verify-worker` and `scripts/verify-release` also accept
`MENTAT_TEST_TIMINGS`. The timing option is applied to the gate's pytest
process. Nested invocations run with their own settings. The protected worker
and release gates still enforce their structured skip checks.

The private JSONL report contains one event per test phase with the node ID,
worker ID, start and stop times, elapsed seconds, result, and any skip or xfail
reason. Workers that finish normally report their elapsed span, exit status, and
peak resident memory for the pytest process. If writing the report fails after
startup, pytest reports the incomplete timing file and preserves the test result.
Keep reports local because node IDs and skip reasons can contain fixture details.
Compare worker counts with the same
revision, test inventory, skip reasons, and toolchain. Compare code changes first
with the same worker count and scheduler.

Run the OpenSpec benchmark with the installed development environment:

```sh
uv run --locked --no-sync python scripts/benchmark_openspec.py
```

It creates temporary committed fixtures with 1, 32, and 128 capabilities,
checks the generated drafts, and reports Git blob-reading subprocess counts
and timings after one warm-up and five measured runs. Compare revisions with
the same interpreter and fixtures. The test suite checks results and subprocess counts;
elapsed times are diagnostic, without a timing threshold.

For runtime phase timings, run an existing Mentat command through the developer
profiler. The command still needs its usual approved contract, candidate,
toolchain, and prepared runner. The profiler does not provision them.

```sh
PROFILE_DIR=$(mktemp -d)
MENTAT_PROFILE_TRACE="$PROFILE_DIR/trace.jsonl" \
  uv run --locked --no-sync python scripts/profile_runtime.py -- \
  showcase polaris verify --repo "$POLARIS" --rev "$REVISION" --json
```

Only this script reads `MENTAT_PROFILE_TRACE`; normal Mentat commands do not
enable tracing. Use an absolute path whose parent already exists. The script
creates a private file, or appends to an operator-owned regular file without
group or other permissions. Unsafe or unwritable destinations are ignored.
Trace writing is best effort and does not change the command's result.
An event is skipped if another writer holds the trace lock; trace collection
never waits for that lock. User cancellation still stops the command.

JSONL events contain generated invocation IDs, sequence numbers, fixed phase
names, durations, and outcomes. They exclude command arguments, paths, input,
output, exception text, and environment values. Nested timings are inclusive;
do not add parent and child durations together. Project formal subprocess
durations include process startup, I/O, scheduling, and teardown. A project Z3
worker triggers separate fresh Python and Z3-import calibration samples to
estimate that overhead; they do not isolate solver time. Timings stay outside
verification evidence bundles.

The profiler also records `runner.process`, `runner.stage` for host staging,
`runner.stage_archive` for Docker tar creation, and
`runner.docker.<operation>` (such as `create`, `cp`,
`start`, and `rm`). Polaris Docker calls keep the `docker.*` names. To profile the
Docker runner, prepare the quickstart repository, its image, and a Docker
context, then approve and profile it locally:

```sh
PROFILE_DIR=$(mktemp -d)
sh examples/quickstart/create.sh "$PROFILE_DIR/quickstart"
repo="$PROFILE_DIR/quickstart"
image=$(python3 -c 'import json, sys; print(json.load(open(sys.argv[1]))["docker_image"])' "$repo/.mentat/contract.json")
mentat runner start
docker --context colima-mentat-runner pull "$image"
mkdir -m 700 "$PROFILE_DIR/state"
base=$(git -C "$repo" rev-parse mentat-demo-base)
fixed=$(git -C "$repo" rev-parse mentat-demo-fixed)
mentat() { uv run --locked --no-sync mentat --state "$PROFILE_DIR/state" "$@"; }
mentat doctor --repo "$repo" --base "$base"
digest=$(mentat spec check --repo "$repo" --base "$base" --json | python3 -c 'import json, sys; print(json.load(sys.stdin)["contract_digest"])')
mentat spec approve "$digest" --repo "$repo" --base "$base"
MENTAT_PROFILE_TRACE="$PROFILE_DIR/trace.jsonl" uv run --locked --no-sync python scripts/profile_runtime.py -- \
  --state "$PROFILE_DIR/state" verify --repo "$repo" --base "$base" --rev "$fixed" --json
```

The trace remains in `PROFILE_DIR` for inspection. Summarize inclusive phase
timings (nested phases overlap):

```sh
python3 - "$PROFILE_DIR/trace.jsonl" <<'PYCODE'
import collections, json, statistics, sys
phases = collections.defaultdict(list)
with open(sys.argv[1], encoding="utf-8") as trace:
    for line in trace:
        event = json.loads(line)
        phases[event["phase"]].append(event["elapsed_seconds"])
if not phases:
    raise SystemExit("profile trace has no events")
for phase, values in sorted(phases.items()):
    print(f"{phase}: count={len(values)} total={sum(values):.3f}s median={statistics.median(values):.3f}s")
PYCODE
```

Each Docker call appears twice, as `runner.docker.<operation>` and as the
`runner.process` call that runs it, and the Docker runner's archive staging and
artifact extraction are not timed.
