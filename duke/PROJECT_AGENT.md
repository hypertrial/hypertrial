# Project agent notes

Repository: `hypertrial/mentat`, with Duke under `duke/`

Visibility: private

## Verification

- Fast: `pnpm typecheck && pnpm test`
- Completion: `pnpm typecheck && pnpm test && pnpm build && pnpm test:e2e`

These commands are wrapped by `scripts/verify-fast` and `scripts/verify`.
Hosted CI (`.github/workflows/ci.yml`) runs the Mentat checks and a Duke checks job (`pnpm typecheck`, `pnpm test`, `pnpm build`). The full gates, including Playwright, the Docker integration test and smoke, run locally.
