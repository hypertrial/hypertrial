# Repository interface. Run `make help` for targets, prerequisites and side effects.
.DEFAULT_GOAL := help
.PHONY: help install build dev open stop typecheck test test-e2e check verify ci clean

help:
	@echo 'Hypertrial Duke targets. Run from duke/, where this Makefile lives. Targets wrap the existing pnpm scripts and scripts/verify.'
	@echo ''
	@echo 'Setup and build'
	@echo '  install      pnpm install --frozen-lockfile. Idempotent. Writes node_modules/.'
	@echo '  build        pnpm build: bundles the web app into packages/web/dist. Needs install.'
	@echo '  dev          pnpm dev: Vite on 127.0.0.1:5173 and the API on 4310. Long-running. Needs install.'
	@echo '  open         build, then start Duke in the background if it is not running and open your browser signed in. Data under DUKE_ROOT (default duke/.dev; Hypertrial state in DUKE_ROOT/data/assurance), port PORT (default 4310) for a new root; an existing root keeps its port. Needs the in-tree Hypertrial build (uv sync --locked at the repository root).'
	@echo '  stop         Stops the Duke that open started for DUKE_ROOT.'
	@echo ''
	@echo 'Checks. None spend model credit.'
	@echo '  typecheck    pnpm -r typecheck: tsc --noEmit in every package. Needs install.'
	@echo '  test         pnpm test: vitest run, unit and package tests. Needs install.'
	@echo '  test-e2e     pnpm test:e2e: Playwright in Chromium with mocked /api/v1. Needs install, Playwright chromium (pnpm exec playwright install chromium, once) and port 5173 free (DUKE_TEST_PORT overrides it; the server is not reused).'
	@echo '  check        typecheck, then test. Routine gate. Needs install.'
	@echo '  verify       test-e2e: browser acceptance claims. With build and check, covers the scripts/verify completion gate.'
	@echo '  ci           build, check, verify, each once. Writes packages/web/dist and runs a browser. Needs install.'
	@echo '  clean        Removes test-results/, playwright-report/ and packages/*/dist. Keeps source, node_modules, .env and state.'

install:
	pnpm install --frozen-lockfile

build: install
	pnpm build

dev: install
	pnpm dev

open: build
	DUKE_ROOT='$(DUKE_ROOT)' PORT='$(PORT)' pnpm exec tsx scripts/open.mts

stop:
	DUKE_ROOT='$(DUKE_ROOT)' pnpm exec tsx scripts/stop.mts

typecheck: install
	pnpm typecheck

test: install
	pnpm test

test-e2e: install
	pnpm test:e2e

check: typecheck test

verify: test-e2e

ci: build check verify

clean:
	rm -rf test-results playwright-report packages/*/dist
