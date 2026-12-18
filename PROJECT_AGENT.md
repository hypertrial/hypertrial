# Project agent notes

Repository: `hypertrial/hypertrial`

## Verification

- Development: `scripts/verify-fast` (ruff check, ruff format check, pyright, pytest, then Duke typecheck and tests). `scripts/test-dev <test files>` runs a serial, fail-fast pytest run.
- Completion: `scripts/verify` (the same Core checks, then `duke/scripts/verify`). Duke's notes are in `duke/AGENTS.md`.
- Engine (v2): `make check` (cargo fmt --check, clippy -D warnings, cargo check, cargo test) is the development and completion gate for changes under `engine/`. Run it locally, because hosted CI does not run these checks yet.
- Docker: `scripts/verify-docker` is required for changes listed in [CONTRIBUTING.md](CONTRIBUTING.md#docker-runner). It refuses to run unless the runner is up, and rejects skipped tests.

An unavailable runner leaves a Docker-affected change incomplete. Record each required gate result against the exact revision.
