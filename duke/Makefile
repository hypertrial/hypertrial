# Repository interface. Run `make help` for targets, prerequisites and side effects.
.DEFAULT_GOAL := help
.PHONY: help setup build dev run typecheck test test-e2e check verify ci smoke clean mentat

help:
	@echo 'Hypertrial Duke targets. Run from duke/, where this Makefile lives. Targets wrap the existing pnpm scripts and scripts/verify.'
	@echo ''
	@echo 'Setup and build'
	@echo '  setup        pnpm install --frozen-lockfile. Idempotent. Writes node_modules/.'
	@echo '  build        pnpm build: bundles the web app into packages/web/dist. Needs setup.'
	@echo '  dev          pnpm dev: Vite on 127.0.0.1:5173 and the API on PORT (default 4310). Long-running. Needs setup.'
	@echo '  run          build, then pnpm start: Duke service on PORT (default 4310). Long-running. Real verification runs the in-tree Mentat build (uv sync --locked at the repository root).'
	@echo ''
	@echo 'Checks. None spend model credit.'
	@echo '  typecheck    pnpm -r typecheck: tsc --noEmit in every package. Needs setup.'
	@echo '  test         pnpm test: vitest run, unit and package tests. Needs setup.'
	@echo '  test-e2e     pnpm test:e2e: Playwright in Chromium with controlled fixtures. Needs setup, Playwright chromium (pnpm exec playwright install chromium, once) and port 5173 free (DUKE_TEST_PORT overrides it; the server is not reused).'
	@echo '  check        typecheck, then test. Routine gate. Needs setup.'
	@echo '  verify       test-e2e: browser acceptance claims. With build and check, covers the scripts/verify completion gate.'
	@echo '  ci           build, check, verify, each once. Writes packages/web/dist and runs a browser. Needs setup.'
	@echo '  smoke        pnpm smoke: runs the in-tree Mentat build (uv sync --locked at the repository root) against a disposable demo project with the Docker runner. No Codex request. Needs setup. Not part of ci.'
	@echo '  clean        Removes test-results/, playwright-report/ and packages/*/dist. Keeps output/ (retained evidence), source, node_modules, .env and state.'
	@echo ''
	@echo 'Omitted'
	@echo '  lint, format, format-check: no linter or formatter is configured in this repository.'
	@echo '  smoke:live: spends Codex model credit. Run pnpm smoke:live directly, not through make.'
	@echo ''
	@echo 'Spends model credit. Not part of ci.'
	@echo '  mentat       Run Mentat local analysis on this repo (spends OpenAI API credit; not part of ci)'

setup:
	pnpm install --frozen-lockfile

build: setup
	pnpm build

dev: setup
	pnpm dev

run: build
	pnpm start

typecheck: setup
	pnpm typecheck

test: setup
	pnpm test

test-e2e: setup
	pnpm test:e2e

check: typecheck test

verify: test-e2e

ci: build check verify

smoke: setup
	pnpm smoke

clean:
	rm -rf test-results playwright-report packages/*/dist

MENTAT ?= mentat
mentat:
	@command -v "$(MENTAT)" >/dev/null 2>&1 || { echo 'mentat not found; install with: uv tool install <path-to-mentat-wheel>' >&2; exit 127; }
	"$(MENTAT)" $(MENTAT_ARGS)
