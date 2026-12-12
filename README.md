# Hypertrial

Hypertrial audits existing software. Agents draft a specification of what the code should do, a human approves it in Duke, and the agents then check the pinned code against it and report supported bugs and gaps. The design is in [`docs/v1-design.md`](docs/v1-design.md).

The audit itself is being built. This checkout currently holds only the plumbing it will run on.

The skeleton contains: the Docker runner (Colima VM, one network-less container per command), the sandboxed command worker, the image builder and the Lean proof checker image, the Claude agent client, the Claude credential (a Keychain-backed API key, or else the `ant auth login` sign-in), and the stdio bridge that Duke uses (`hypertrial bridge --stdio`, protocol 2). The Claude cost cap and the hash-chained decision journal are kept library code; the CLI and the bridge do not reach them yet.

Duke, the presentation app, lives in [`duke/`](duke/README.md) with its own [AGENTS.md](duke/AGENTS.md).

## Commands

- `make setup`: install Python dependencies with `uv sync --locked`.
- `make check`: lint, format check, pyright and the test suite.
- `scripts/verify-fast`: the development gate (Core checks, then Duke typecheck and tests).
- `scripts/verify`: the completion gate (Core checks, then `duke/scripts/verify`).
- `scripts/verify-docker`: the Docker-marked tests, against a running runner.
- `uv run hypertrial --version --json`: print the package identity.
