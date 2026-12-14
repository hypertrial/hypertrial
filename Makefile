.DEFAULT_GOAL := help
.PHONY: help install dev stop build lint typecheck test check ci clean

help:
	@echo 'Hypertrial make targets. Run from the repository root; each target wraps a native command.'
	@echo 'Every target except help, build, clean and stop runs install first.'
	@echo ''
	@echo '  dev         Start Duke (if it is not running) and open it in your browser, signed in. Installs Hypertrial and Duke dependencies first.'
	@echo '              DUKE_ROOT=<dir> uses another private data folder (default duke/.dev); PORT=<n> sets a new folder'"'"'s port (default 4310).'
	@echo '  stop        Stop that Duke.'
	@echo '  install     uv sync --locked: creates or updates .venv (idempotent). Needs uv.'
	@echo '  build       uv build --no-sources: writes an sdist and wheel to dist/.'
	@echo '  lint        ruff check . and ruff format --check . (repo rules in pyproject.toml).'
	@echo '  typecheck   pyright in basic mode on src/hypertrial (pyproject.toml).'
	@echo '  test        pytest -q -rs, except tests/test_static_checks.py, which typecheck already runs.'
	@echo '  check       lint, typecheck, test. The development gate.'
	@echo '  ci          build, check, the hosted CI job (Python syntax of tracked *.py files and git diff --check HEAD^1 HEAD), then Duke'"'"'s gate (duke/scripts/verify). Full local gate. Writes dist/, .venv, duke/node_modules and tool caches (.pytest_cache, .ruff_cache, .hypothesis, __pycache__).'
	@echo '  clean       Removes dist/, .pytest_cache, .ruff_cache, .hypothesis and __pycache__ outside .venv. Keeps source and .venv.'
	@echo ''
	@echo 'Not wrapped: scripts/verify-docker (needs the running Docker runner).'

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

lint: install
	uv run --locked --no-sync ruff check .
	uv run --locked --no-sync ruff format --check .

typecheck: install
	uv run --locked --no-sync pyright

test: install
	uv run --locked --no-sync pytest -q -rs --ignore=tests/test_static_checks.py

check: lint typecheck test

ci: build check
	uv run --locked --no-sync python -c "import subprocess; from pathlib import Path; paths = subprocess.check_output(['git', 'ls-files', '-z', '--', '*.py', ':!duke']).split(b'\0'); [compile(Path(p.decode('utf-8', 'surrogateescape')).read_bytes(), p.decode('utf-8', 'surrogateescape'), 'exec', dont_inherit=True) for p in paths if p]"
	git diff --check HEAD^1 HEAD
	(cd duke && pnpm install --frozen-lockfile)
	sh duke/scripts/verify

clean:
	rm -rf dist .pytest_cache .ruff_cache .hypothesis
	find . -path ./.venv -prune -o -name __pycache__ -type d -exec rm -rf {} +
