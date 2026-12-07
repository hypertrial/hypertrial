# Project agent notes

Repository: `hypertrial/cockpit-folder/cockpit`

Visibility: private

## Verification

- Fast: `pnpm typecheck && pnpm test`
- Completion: `pnpm typecheck && pnpm test && pnpm build && pnpm test:e2e`

These commands are wrapped by `scripts/verify-fast` and `scripts/verify`.
Local verification is authoritative; this repository has no hosted CI.
