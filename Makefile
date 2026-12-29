.DEFAULT_GOAL := help
.PHONY: help setup install dev stop preview require-cargo build format format-check lint typecheck test check verify ci clean

# The cargo that runs engine/. Override with CARGO=<path> when it is not on PATH.
CARGO ?= cargo

# Engine targets run this first, so a missing cargo fails before any Python step runs.
require-cargo:
	@command -v "$(CARGO)" >/dev/null 2>&1 || { echo 'cargo not found: install Rust with rustup (engine/rust-toolchain.toml pins the version) or set CARGO=<path>' >&2; exit 1; }

help:
	@echo 'Hypertrial make targets. Run from the repository root; each target wraps a native command.'
	@echo 'Full contributor setup needs Python 3.12, uv, Node.js 24 and pnpm, and Rust (cargo from rustup; engine/rust-toolchain.toml pins the toolchain and rustup installs it on first use). Run setup once; the Python, Duke and engine targets install what they need.'
	@echo 'build, format, format-check, lint, typecheck, test, check and ci need cargo and fail at once without it. clean and help do not.'
	@echo 'Side effects: setup, install and the Python targets write .venv/. build writes dist/, duke/packages/*/dist and engine/target/. lint, typecheck, test, check and ci write engine/target/. verify writes duke/test-results and duke/playwright-report.'
	@echo 'engine/ is the v2 Rust workspace. Its targets run cargo from engine/ (CARGO=<path> selects another cargo). v1 is the Python engine in src/hypertrial with Duke.'
	@echo ''
	@echo '  setup         install, then Duke pnpm dependencies and the Playwright Chromium browser (uses the network).'
	@echo '  install       uv sync --locked: creates or updates .venv (idempotent). Needs uv.'
	@echo '  build         uv build --no-sources: writes an sdist and wheel to dist/, then Duke builds packages/web/dist, then cargo build --locked for engine/ (writes engine/target/).'
	@echo '  format        ruff format . Rewrites Python source on purpose. Then cargo fmt in engine/ rewrites Rust source.'
	@echo '  format-check  ruff format --check . Then cargo fmt --check in engine/. Fails on any difference and writes nothing.'
	@echo '  lint          ruff check . (repo rules in pyproject.toml). Duke has no separate linter. Then cargo clippy --all-targets --locked -- -D warnings in engine/.'
	@echo '  typecheck     pyright in basic mode on src/hypertrial, then tsc in each Duke package. Then cargo check --all-targets --locked in engine/.'
	@echo '  test          pytest -q -rs, except tests/test_static_checks.py (typecheck runs it), then Duke vitest. Then cargo test --locked in engine/.'
	@echo '  check         format-check, lint, typecheck and test, each covering Python, Duke and engine/. The development gate.'
	@echo '  verify        Duke Playwright suite on mocked /api/v1: the review workspace acceptance cases. Needs setup and port 5173 free.'
	@echo '  ci            build, check, verify, then the hosted CI checks: Python syntax of tracked *.py files and git diff --check HEAD^1 HEAD.'
	@echo '  preview       Open the prerecorded v2 queue in the browser on 127.0.0.1 (automatic port, private link, one hour). Ctrl-C stops it.'
	@echo '                Apple Silicon macOS, Command Line Tools and rustup. First build may download Rust and locked crates.'
	@echo '                Writes engine/target/. No setup, VM, credentials, paid calls or target execution.'
	@echo '  dev           Start Duke (if it is not running) and open it in your browser, signed in. Installs Hypertrial and Duke dependencies first.'
	@echo '                DUKE_ROOT=<dir> uses another private data folder (default duke/.dev); PORT=<n> sets a new folder'"'"'s port (default 4310).'
	@echo '  stop          Stop that Duke.'
	@echo '  clean         Removes dist/, caches, Duke test-results/, playwright-report/, packages/*/dist outside .venv, and engine/target/. Keeps source, .venv, node_modules, .env and Duke state.'
	@echo ''
	@echo 'Not wrapped: scripts/verify-docker (needs the running Docker runner; required for changes listed in CONTRIBUTING.md). Audit runs spend model credit, so no target runs them.'

setup: install
	$(MAKE) -C duke install
	cd duke && pnpm exec playwright install chromium

install:
	uv sync --locked

# Sets $root to DUKE_ROOT made absolute against the repository root. $(abspath) would split a path with a space into words.
resolve_duke_root = root="$(DUKE_ROOT)"; case "$$root" in ''|/*) ;; *) root="$(CURDIR)/$$root" ;; esac;

preview:
	@CARGO="$(CARGO)" exec sh scripts/preview

dev: install
	$(resolve_duke_root) $(MAKE) -C duke open DUKE_ROOT="$$root" PORT='$(PORT)'

stop:
	$(resolve_duke_root) $(MAKE) -C duke install stop DUKE_ROOT="$$root"

build: require-cargo
	uv build --no-sources
	$(MAKE) -C duke build
	cd engine && "$(CARGO)" build --locked

format: require-cargo install
	uv run --locked --no-sync ruff format .
	cd engine && "$(CARGO)" fmt

format-check: require-cargo install
	uv run --locked --no-sync ruff format --check .
	cd engine && "$(CARGO)" fmt --check

lint: require-cargo install
	uv run --locked --no-sync ruff check .
	cd engine && "$(CARGO)" clippy --all-targets --locked -- -D warnings

typecheck: require-cargo install
	uv run --locked --no-sync pyright
	$(MAKE) -C duke typecheck
	cd engine && "$(CARGO)" check --all-targets --locked

test: require-cargo install
	uv run --locked --no-sync pytest -q -rs --ignore=tests/test_static_checks.py
	$(MAKE) -C duke test
	cd engine && "$(CARGO)" test --locked

check: format-check lint typecheck test

# Duke's browser suite checks the review workspace acceptance cases against mocked API responses.
verify:
	$(MAKE) -C duke verify

# Shared prerequisites run once per invocation. The source checks run after the gates they follow.
ci: build check verify
	uv run --locked --no-sync python -c "import subprocess; from pathlib import Path; paths = subprocess.check_output(['git', 'ls-files', '-z', '--', '*.py', ':!duke']).split(b'\0'); [compile(Path(p.decode('utf-8', 'surrogateescape')).read_bytes(), p.decode('utf-8', 'surrogateescape'), 'exec', dont_inherit=True) for p in paths if p]"
	git diff --check HEAD^1 HEAD

clean:
	rm -rf dist .pytest_cache .ruff_cache .hypothesis engine/target
	find . -path ./.venv -prune -o -name __pycache__ -type d -exec rm -rf {} +
	$(MAKE) -C duke clean
