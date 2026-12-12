# Contributing to Hypertrial

Use Python 3.12, uv, and Git. Duke, in `duke/`, needs Node.js 24 or later and the pnpm version pinned in `duke/package.json`; the gates install its dependencies.

```sh
uv sync --locked
scripts/verify-fast
```

`make help` lists the Make targets that wrap these commands. Run `scripts/verify` before pushing. The hosted CI check only parses tracked Python and checks commit whitespace; it does not run the gates.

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
