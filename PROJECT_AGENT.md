# Project agent notes

Repository: `hypertrial/mentat`

Visibility: public

## Verification

- Development tests: `scripts/test-dev` runs lint, claims, and a smoke suite. Pass one or more test files or node IDs for a serial, fail-fast run.
- Fast: `uv run --locked --no-sync ruff check . && sh -c 'uv run --locked --no-sync mentat claims check --repo . --base "$(git rev-parse HEAD)"'`
- Completion: `uv run --locked --no-sync ruff check . && sh -c 'uv run --locked --no-sync mentat claims check --repo . --base "$(git rev-parse HEAD)"' && uv run --locked --no-sync pytest -q -rs`

The fast and completion checks are wrapped by `scripts/verify-fast` and `scripts/verify`. `scripts/verify-fast` also runs Duke's typecheck and unit tests, and `scripts/verify` runs `duke/scripts/verify`. Duke's notes are in `duke/AGENTS.md` and `duke/PROJECT_AGENT.md`.
Changes to the five checker inputs (`src/mentat/proof_checker.py`, `src/mentat/proof_lean.py`, `src/mentat/canonical.py`, `tests/test_proof_checker.py` and `tests/conftest.py`) also require
`scripts/verify-worker` in the dedicated Linux worker, with no skipped checker fixtures. Those changes are blocked until M11 moves the Lean checker into the runner. Changes outside those five files do not need it.

`scripts/verify-docker` is required for changes to the worker, runner, Colima and runtime code (`worker_docker.py`, `runner.py`, `colima.py`, `image.py`, `autonomy_runtime.py`). It runs the docker-marked tests against the running runner; `scripts/verify` skips them.
An unavailable worker or runner leaves the change incomplete and unmerged. Record each required gate result against the exact revision.
The required hosted check only parses tracked Python and checks commit whitespace. Run local verification as the source of truth. Before release, run `scripts/verify-release` on Linux and Apple Silicon macOS with the prerequisites in CONTRIBUTING; it rejects skipped tests. Read README and CONTRIBUTING before changing behavior.
