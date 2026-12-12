.DEFAULT_GOAL := help
.PHONY: help duke dev duke-stop setup build lint typecheck test check hosted-ci ci clean

help:
	@echo 'Hypertrial make targets. Run from the repository root; each target wraps a native command.'
	@echo 'Every target except help, build, clean and duke-stop runs setup first.'
	@echo ''
	@echo '  duke        Start Duke (if it is not running) and open it in your browser, signed in. Installs Hypertrial and Duke dependencies first.'
	@echo '              DUKE_ROOT=<dir> uses another private data folder (default duke/.dev); PORT=<n> sets a new folder'"'"'s port (default 4310).'
	@echo '  dev         Same as duke.'
	@echo '  duke-stop   Stop that Duke.'
	@echo '  setup       uv sync --locked: creates or updates .venv (idempotent). Needs uv.'
	@echo '  build       uv build --no-sources: writes an sdist and wheel to dist/.'
	@echo '  lint        ruff check . and ruff format --check . (repo rules in pyproject.toml).'
	@echo '  typecheck   pyright in basic mode on src/hypertrial (pyproject.toml).'
	@echo '  test        pytest -q -rs, except tests/test_static_checks.py, which typecheck already runs.'
	@echo '  check       lint, typecheck, test. The development gate.'
	@echo '  hosted-ci   The hosted CI job: Python syntax of tracked *.py files and git diff --check HEAD^1 HEAD (committed HEAD only).'
	@echo '  ci          build, check, hosted-ci, then Duke'"'"'s gate (duke/scripts/verify). Full local gate. Writes dist/, .venv, duke/node_modules and tool caches (.pytest_cache, .ruff_cache, .hypothesis, __pycache__).'
	@echo '  clean       Removes dist/, .pytest_cache, .ruff_cache, .hypothesis and __pycache__ outside .venv. Keeps source and .venv.'
	@echo ''
	@echo 'Not wrapped: scripts/verify-docker (needs the running Docker runner).'

setup:
	uv sync --locked

duke: setup
	$(MAKE) -C duke open DUKE_ROOT='$(if $(DUKE_ROOT),$(abspath $(DUKE_ROOT)))' PORT='$(PORT)'

dev: duke

duke-stop:
	$(MAKE) -C duke setup stop DUKE_ROOT='$(if $(DUKE_ROOT),$(abspath $(DUKE_ROOT)))'

build:
	uv build --no-sources

lint: setup
	uv run --locked --no-sync ruff check .
	uv run --locked --no-sync ruff format --check .

typecheck: setup
	uv run --locked --no-sync pyright

test: setup
	uv run --locked --no-sync pytest -q -rs --ignore=tests/test_static_checks.py

check: lint typecheck test

hosted-ci: setup
	uv run --locked --no-sync python -c "import subprocess; from pathlib import Path; paths = subprocess.check_output(['git', 'ls-files', '-z', '--', '*.py', ':!duke']).split(b'\0'); [compile(Path(p.decode('utf-8', 'surrogateescape')).read_bytes(), p.decode('utf-8', 'surrogateescape'), 'exec', dont_inherit=True) for p in paths if p]"
	git diff --check HEAD^1 HEAD

ci: build check hosted-ci
	(cd duke && pnpm install --frozen-lockfile)
	sh duke/scripts/verify

clean:
	rm -rf dist .pytest_cache .ruff_cache .hypothesis
	find . -path ./.venv -prune -o -name __pycache__ -type d -exec rm -rf {} +
