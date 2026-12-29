# Hypertrial

Try the [v2 Python developer preview](docs/python-preview.md) on Apple Silicon macOS. Run `make preview` in this checkout to inspect the prerecorded example without a VM or credentials. See the missed behavior, the repair and the evidence in one read-only view. The alpha covers cooperative Python projects. The [stable v2 requirements](docs/v2-acceptance.md) remain in force.

## Frozen v1

Hypertrial audits existing software. Agents draft a specification of what the code should do, a human approves it in Duke, and the agents then check the pinned code against it and report supported bugs and gaps. The design is in [`docs/design.md`](docs/design.md).

Run `make dev` to open the v1 [Hypertrial app](duke/README.md) on macOS. Add a Git repository, choose a commit and scope, and check the spending, time and round limits before starting. Starting an audit or approving its specification can run tools and use model credit.

The [review workspace](docs/review-workspace.md) lets you inspect claims, pinned source and recorded evidence, publish a report and compare published audits. Inspection does not run checks or call a model. Choose Classic in Settings to switch presentations.

Duke communicates with Core through the protocol 3 stdio bridge (`hypertrial bridge --stdio`). Core owns the audit records, budget and decisions. Duke keeps preferences and review markers locally. See [Duke's instructions](duke/AGENTS.md) for development.

## Commands

We follow [Hypertrial Make v1.0.0](https://github.com/hypertrial/standards/blob/v1.0.0/standards/make.md) (Hypertrial Standards `v1.0.0`, commit `e44c167649320672768e64fca5f4fce2982dd09a51a18539b6240d161cfdcd06`). Its extension rules and the other v1 standards are not yet assessed here.
Run `make help` for this project's commands and prerequisites. The `build`, `format`, `format-check`, `lint`, `typecheck`, `test`, `check` and `ci` targets need Rust: cargo from rustup, with the toolchain pinned in `engine/rust-toolchain.toml`. Without cargo they stop at once with a message. `CARGO=<path>` selects another cargo.

| Command | Runs here |
| --- | --- |
| `make setup` | `make install`, then Duke's `pnpm install --frozen-lockfile` and Playwright Chromium (network) |
| `make install` | `uv sync --locked`: creates or updates `.venv` |
| `make preview` | Opens the read-only v2 example on a private `127.0.0.1` port for up to one hour. Requires Apple Silicon macOS, Command Line Tools and rustup. Builds the CLI in `engine/target/` and may download Rust and locked crates. No VM, setup or credentials. Stop with Ctrl-C. |
| `make dev` / `make stop` | Starts or stops Duke for a private data folder (`DUKE_ROOT`, default `duke/.dev`) |
| `make build` | `uv build --no-sources` (sdist and wheel in `dist/`), then Duke's web bundle, then `cargo build --locked` in `engine/` (`engine/target/`) |
| `make format` / `make format-check` | `ruff format .` (edits source) / `ruff format --check .`; in `engine/`, `cargo fmt` (edits source) / `cargo fmt --check` |
| `make lint` | `ruff check .`; in `engine/`, `cargo clippy --all-targets --locked -- -D warnings` |
| `make typecheck` | `pyright` on `src/hypertrial`, then `tsc` in each Duke package; in `engine/`, `cargo check --all-targets --locked` |
| `make test` | `pytest` without `tests/test_static_checks.py`, then Duke's Vitest suite; in `engine/`, `cargo test --locked` |
| `make check` | format-check, lint, typecheck and test, each covering Python, Duke and `engine/` |
| `make verify` | Duke's Playwright suite on mocked API responses |
| `make ci` | build, check, verify, then the Python syntax and `git diff --check` checks from hosted CI |
| `make clean` | removes `dist/`, Python caches, Duke's test output and `engine/target/`; keeps `.venv`, source and Duke state |

`make verify` checks the review workspace acceptance cases that the Duke suite covers. It does not check audit results, the Docker runner, or every width, contrast and theme case in [the workspace specification](docs/review-workspace.md). It needs no model credit.

Not wrapped: `scripts/verify-docker`. It needs the running Docker runner and is required only for the changes listed in [CONTRIBUTING.md](CONTRIBUTING.md#docker-runner). Audit runs spend model credit, so no `make` target runs them.

The engine in `engine/` needs Rust. `make setup` does not install Rust: rustup installs the pinned toolchain on the first `cargo` run in `engine/`. `make verify` does not cover the engine yet. Hosted CI does not run the cargo checks yet, so `make check` and `make ci` run them locally.

`scripts/verify-fast` (development gate) and `scripts/verify` (completion gate) run the v1 Python and Duke checks only. They do not run cargo, so a change under `engine/` also needs `make check`.

Print the package identity with `uv run hypertrial --version --json`.
