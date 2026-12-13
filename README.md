# Hypertrial

Hypertrial audits existing software. Agents draft a specification of what the code should do, a human approves it in Duke, and the agents then check the pinned code against it and report supported bugs and gaps. The design is in [`docs/v1-design.md`](docs/v1-design.md).

Run `make dev` to open the local [Hypertrial app](duke/README.md) on macOS. Add a Git repository, choose a commit and scope, and check the spending, time and round limits before starting. Starting an audit or approving its specification can run tools and use model credit.

The [review workspace](docs/review-workspace.md) lets you inspect claims, pinned source and recorded evidence, publish a report and compare published audits. Inspection does not run checks or call a model. Choose Classic in Settings to switch presentations.

Duke communicates with Core through the protocol 3 stdio bridge (`hypertrial bridge --stdio`). Core owns the audit records, budget and decisions. Duke keeps preferences and review markers locally. See [Duke's instructions](duke/AGENTS.md) for development.

## Commands

- `make install`: install Python dependencies with `uv sync --locked`.
- `make check`: lint, format check, pyright and the test suite.
- `scripts/verify-fast`: the development gate (Core checks, then Duke typecheck and tests).
- `scripts/verify`: the completion gate (Core checks, then `duke/scripts/verify`).
- `scripts/verify-docker`: the Docker-marked tests, against a running runner.
- `uv run hypertrial --version --json`: print the package identity.
