.DEFAULT_GOAL := help
.PHONY: help setup build lint typecheck test check verify hosted-ci ci clean mentat

MENTAT ?= mentat

help:
	@echo 'Mentat make targets. Run from the repository root; each target wraps a native command.'
	@echo 'Every target except build and clean runs setup first.'
	@echo ''
	@echo '  setup       uv sync --locked --extra polaris: creates or updates .venv (idempotent). Needs uv.'
	@echo '  build       uv build --no-sources: writes an sdist and wheel to dist/.'
	@echo '  lint        ruff check . (repo rules). Formatting is not a target: ruff format is not configured or gated.'
	@echo '  typecheck   pyright in basic mode on src/mentat (pyproject.toml).'
	@echo '  test        pytest -q -rs, except tests/test_static_checks.py, which typecheck already runs.'
	@echo '  check       lint, typecheck, test. The development gate.'
	@echo '  verify      mentat claims check against HEAD. Evaluates declared claims; runs no tests.'
	@echo '  hosted-ci   The hosted CI job: Python syntax of tracked *.py files and git diff --check HEAD^1 HEAD (committed HEAD only).'
	@echo '  ci          build, check, verify, hosted-ci, then Duke'"'"'s gate (duke/scripts/verify). Full local gate. Writes dist/, .venv, duke/node_modules and tool caches (.pytest_cache, .ruff_cache, .hypothesis, __pycache__).'
	@echo '  clean       Removes dist/, .pytest_cache, .ruff_cache, .hypothesis and __pycache__ outside .venv. Keeps source, .mentat/ evidence and .venv.'
	@echo '  mentat      Run Mentat local analysis on this repo (spends OpenAI API credit; not part of ci).'
	@echo '              Needs mentat on PATH: uv tool install <path-to-pinned-mentat-wheel>.'
	@echo ''
	@echo 'Not wrapped: scripts/verify-worker (only for changes to the five checker inputs, blocked until M11) and scripts/verify-release (needs the Linux proof-checker worker and Nano ID and Iceberg Go mirrors).'

setup:
	uv sync --locked --extra polaris

build:
	uv build --no-sources

lint: setup
	uv run --locked --no-sync ruff check .

typecheck: setup
	uv run --locked --no-sync pyright

test: setup
	uv run --locked --no-sync pytest -q -rs --ignore=tests/test_static_checks.py

check: lint typecheck test

verify: setup
	uv run --locked --no-sync mentat claims check --repo . --base "$$(git rev-parse HEAD)"

hosted-ci: setup
	uv run --locked --no-sync python -c "import subprocess; from pathlib import Path; paths = subprocess.check_output(['git', 'ls-files', '-z', '--', '*.py', ':!duke']).split(b'\0'); [compile(Path(p.decode('utf-8', 'surrogateescape')).read_bytes(), p.decode('utf-8', 'surrogateescape'), 'exec', dont_inherit=True) for p in paths if p]"
	git diff --check HEAD^1 HEAD

ci: build check verify hosted-ci
	(cd duke && pnpm install --frozen-lockfile)
	sh duke/scripts/verify

clean:
	rm -rf dist .pytest_cache .ruff_cache .hypothesis
	find . -path ./.venv -prune -o -name __pycache__ -type d -exec rm -rf {} +

mentat:
	@command -v "$(MENTAT)" >/dev/null 2>&1 || { echo 'mentat not found; install with: uv tool install <path-to-pinned-mentat-wheel>' >&2; exit 127; }
	"$(MENTAT)" $(MENTAT_ARGS)
