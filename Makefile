.DEFAULT_GOAL := help
.PHONY: help setup install dev stop build format format-check lint typecheck test check verify ci clean

help:
	@echo 'Hypertrial make targets. Run from the repository root; each target wraps a native command.'
	@echo 'Needs Python 3.12, uv, Node.js 24 and pnpm. Run setup once; the Python and Duke targets install what they need.'
	@echo 'Side effects: setup, install and the Python targets write .venv/. build writes dist/ and duke/packages/*/dist. verify writes duke/test-results and duke/playwright-report.'
	@echo ''
	@echo '  setup         install, then Duke pnpm dependencies and the Playwright Chromium browser (uses the network).'
	@echo '  install       uv sync --locked: creates or updates .venv (idempotent). Needs uv.'
	@echo '  build         uv build --no-sources: writes an sdist and wheel to dist/, then Duke builds packages/web/dist.'
	@echo '  format        ruff format . Rewrites Python source on purpose.'
	@echo '  format-check  ruff format --check . Fails on any difference and writes nothing.'
	@echo '  lint          ruff check . (repo rules in pyproject.toml). Duke has no separate linter.'
	@echo '  typecheck     pyright in basic mode on src/hypertrial, then tsc in each Duke package.'
	@echo '  test          pytest -q -rs, except tests/test_static_checks.py (typecheck runs it), then Duke vitest.'
	@echo '  check         format-check, lint, typecheck and test. The development gate.'
	@echo '  verify        Duke Playwright suite on mocked /api/v1: the review workspace acceptance cases. Needs setup and port 5173 free.'
	@echo '  ci            build, check, verify, then the hosted CI checks: Python syntax of tracked *.py files and git diff --check HEAD^1 HEAD.'
	@echo '  dev           Start Duke (if it is not running) and open it in your browser, signed in. Installs Hypertrial and Duke dependencies first.'
	@echo '                DUKE_ROOT=<dir> uses another private data folder (default duke/.dev); PORT=<n> sets a new folder'"'"'s port (default 4310).'
	@echo '  stop          Stop that Duke.'
	@echo '  clean         Removes dist/, caches and Duke test-results/, playwright-report/, packages/*/dist outside .venv. Keeps source, .venv, node_modules, .env and Duke state.'
	@echo ''
	@echo 'Not wrapped: scripts/verify-docker (needs the running Docker runner; required for changes listed in CONTRIBUTING.md). Audit runs spend model credit, so no target runs them.'

setup: install
	$(MAKE) -C duke install
	cd duke && pnpm exec playwright install chromium

install:
	uv sync --locked

# Sets $root to DUKE_ROOT made absolute against the repository root. $(abspath) would split a path with a space into words.
resolve_duke_root = root="$(DUKE_ROOT)"; case "$$root" in ''|/*) ;; *) root="$(CURDIR)/$$root" ;; esac;

dev: install
	$(resolve_duke_root) $(MAKE) -C duke open DUKE_ROOT="$$root" PORT='$(PORT)'

stop:
	$(resolve_duke_root) $(MAKE) -C duke install stop DUKE_ROOT="$$root"

build:
	uv build --no-sources
	$(MAKE) -C duke build

format: install
	uv run --locked --no-sync ruff format .

format-check: install
	uv run --locked --no-sync ruff format --check .

lint: install
	uv run --locked --no-sync ruff check .

typecheck: install
	uv run --locked --no-sync pyright
	$(MAKE) -C duke typecheck

test: install
	uv run --locked --no-sync pytest -q -rs --ignore=tests/test_static_checks.py
	$(MAKE) -C duke test

check: format-check lint typecheck test

# Duke's browser suite checks the review workspace acceptance cases against mocked API responses.
verify:
	$(MAKE) -C duke verify

# Shared prerequisites run once per invocation. The source checks run after the gates they follow.
ci: build check verify
	uv run --locked --no-sync python -c "import subprocess; from pathlib import Path; paths = subprocess.check_output(['git', 'ls-files', '-z', '--', '*.py', ':!duke']).split(b'\0'); [compile(Path(p.decode('utf-8', 'surrogateescape')).read_bytes(), p.decode('utf-8', 'surrogateescape'), 'exec', dont_inherit=True) for p in paths if p]"
	git diff --check HEAD^1 HEAD

clean:
	rm -rf dist .pytest_cache .ruff_cache .hypothesis
	find . -path ./.venv -prune -o -name __pycache__ -type d -exec rm -rf {} +
	$(MAKE) -C duke clean
