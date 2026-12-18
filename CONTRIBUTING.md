# Contributing to Hypertrial

Use Python 3.12, uv, and Git. Duke, in `duke/`, needs Node.js 24 or later and the pnpm version pinned in `duke/package.json`; the gates install its dependencies. The v2 engine in `engine/` needs Rust (see [Engine (v2)](#engine-v2)).

```sh
uv sync --locked
scripts/verify-fast
```

`make help` lists the Make targets that wrap these commands. Run `scripts/verify` before pushing; it covers the v1 checks only, so a change under `engine/` also needs `make check`. Hosted CI checks tracked Python syntax and commit whitespace, then typechecks, tests and builds Duke in a separate job. Run the Core suite and browser checks locally.

## Engine (v2)

The v2 Rust workspace is in `engine/`. It needs Rust with `cargo` from [rustup](https://rustup.rs). `engine/rust-toolchain.toml` pins the toolchain and its `rustfmt` and `clippy` components, and rustup installs them on the first `cargo` run in `engine/`.

The `make` targets `build`, `format`, `format-check`, `lint`, `typecheck`, `test`, `check` and `ci` need cargo. Without it they stop at once with a message. `make clean` and `make help` do not need it. `CARGO=<path>` selects another cargo.

```sh
cd engine
cargo fmt --check
cargo check --all-targets --locked
cargo clippy --all-targets --locked -- -D warnings
cargo test --locked
```

`make format-check`, `make lint`, `make typecheck` and `make test` run these commands, and `make check` and `make ci` run them locally. Hosted CI does not run them yet.

## Docker runner

`scripts/verify-docker` needs the runner VM and the Lean image:

```sh
uv run hypertrial runner start
uv run hypertrial image build --repo <repo>
```

The Lean image has no CLI command. Build it through the bridge with `runner.image.build` and `"template": "lean"`.

`scripts/verify-docker` is required for changes to the proof checker inputs (`src/hypertrial/proof_checker.py`, `src/hypertrial/proof_lean.py`, `src/hypertrial/canonical.py`, `tests/test_proof_checker.py`, `tests/conftest.py`), and for changes to the worker, runner, Colima and image code (`worker_docker.py`, `runner.py`, `colima.py`, `image.py`, `image_templates.py`). It runs the Docker-marked tests with skips rejected; `scripts/verify` does not run them.

## Keys

The Claude API key is stored in the macOS login Keychain, never in the repository or in argv: `uv run hypertrial settings api-key set`.
