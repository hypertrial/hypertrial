# Mentat

Mentat is the Hypertrial v1 rebuild. This checkout keeps only the reusable plumbing of the previous system, so the analysis workflows are rebuilt on top of a small, tested core rather than carried forward.

The skeleton contains: the Docker runner (Colima VM, one network-less container per command), the sandboxed command worker, the image builder and the Lean proof checker image, the Claude agent client, the Keychain-backed OpenAI key, and the stdio bridge that Duke uses (`mentat bridge --stdio`, protocol 2). The Claude cost cap and the hash-chained decision journal are kept library code; the CLI and the bridge do not reach them yet.

Duke, the presentation app, lives in [`duke/`](duke/README.md) with its own [AGENTS.md](duke/AGENTS.md).

## Commands

- `make setup`: install Python dependencies with `uv sync --locked`.
- `make check`: lint, format check, pyright and the test suite.
- `scripts/verify-fast`: the development gate (Mentat checks, then Duke typecheck and tests).
- `scripts/verify`: the completion gate (Mentat checks, then `duke/scripts/verify`).
- `scripts/verify-docker`: the Docker-marked tests, against a running runner.
- `uv run mentat --version --json`: print the package identity.
