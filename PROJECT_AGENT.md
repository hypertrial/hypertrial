# Project agent notes

Repository: `hypertrial/mentat`

Visibility: public

## Verification

- Development tests: `scripts/test-dev` runs lint, claims, and a smoke suite. Pass one or more test files or node IDs for a serial, fail-fast run.
- Fast: `uv run --locked --no-sync ruff check . && sh -c 'uv run --locked --no-sync mentat claims check --repo . --base "$(git rev-parse HEAD)"'`
- Completion: `uv run --locked --no-sync ruff check . && sh -c 'uv run --locked --no-sync mentat claims check --repo . --base "$(git rev-parse HEAD)"' && uv run --locked --no-sync pytest -q -rs`

The fast and completion checks are wrapped by `scripts/verify-fast` and `scripts/verify`.
Completion also requires `scripts/verify-worker` in the dedicated Linux worker;
the real checker fixtures may not be skipped. An unavailable worker leaves the
change incomplete and unmerged. Record both gate results against the exact revision.
The required hosted check only parses tracked Python and checks commit whitespace. Run local verification as the source of truth. Before release, run `scripts/verify-release` on Linux and Apple Silicon macOS with the prerequisites in CONTRIBUTING; it rejects skipped tests. Read README and CONTRIBUTING before changing behavior.
