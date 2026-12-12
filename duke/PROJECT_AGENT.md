# Project agent notes

Repository: `hypertrial/hypertrial`, with Duke under `duke/`

Visibility: private

## Verification

- Fast: `pnpm typecheck && pnpm test`
- Completion: `pnpm typecheck && pnpm test && pnpm build && pnpm test:e2e`

These commands are wrapped by `scripts/verify-fast` and `scripts/verify`.
Hosted CI (`.github/workflows/ci.yml`) runs the Hypertrial checks and a Duke checks job (`pnpm typecheck`, `pnpm test`, `pnpm build`). The full gates, including Playwright, run locally.
