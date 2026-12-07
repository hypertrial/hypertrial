# Internal Mentat and Duke pairing

## Current pin

Duke and Mentat are one repository, so they always pair with the same commit. Development runs the in-tree Mentat build, `.venv/bin/mentat` at the repository root, created by `uv sync --locked`. Duke expects the identity that build reports from `mentat --version --json`: `{version, packageDigest, codex}`. Nothing is committed to record the pair, and nothing is re-pinned. A change to `src/mentat` changes the expected identity with the code.

Duke compares the expected identity with the bridge's `initialize` response on every connect and calls no operational method on a mismatch. The readiness probe checks `MENTAT_BIN`'s own identity before it runs `doctor`. `MENTAT_BIN` may name another executable, but it must report the same identity. If the in-tree build is missing, Duke stops and asks for `uv sync --locked` at the repository root.

In a source checkout the in-tree build always wins. A release identity is used only where no in-tree build exists, and the two must agree where both exist. The Docker integration test runs only with `DUKE_DOCKER_TESTS=1`, as root `scripts/verify-docker` sets it.

A release gets its identity from the release manifest. `scripts/release-pair.mjs` reads it from the Mentat wheel built from the same commit and requires it to equal the in-tree build of that checkout. `scripts/duke-local.mjs` passes it to the server as `DUKE_MENTAT_IDENTITY`, and the server refuses any bridge that reports another build. `pnpm smoke` runs the in-tree build with no further setup. The Mentat integration test runs only with `DUKE_DOCKER_TESTS=1`, as root `scripts/verify-docker` sets it.

> Historical record. The Codex CLI 0.153.4 entries below were the runtime for this pair. The Codex version is now the one the Mentat build reports (see the [README](../README.md#source-setup)). The records below are unchanged.

**Qualified for internal use** on 2026-11-25. Duke work and decisions are tracked in Pad WORK-32.

| Build input | Pinned value |
| --- | --- |
| Mentat source | `d7931bfa425163f78f3541dedb9430318799251d` |
| Mentat tree | `c52ed07e93b4814651029490cb52ba9cfbc89701` |
| Mentat `uv.lock` SHA-256 | `579cdb6bc6f0b63c05c8ada50124e0e198ee03c05f861bba14eeacd74d518595` |
| `hypertrial_mentat-0.1.2-py3-none-any.whl` SHA-256 | `3b57ab265bcf08f7956dae7237611ff511ed29577220eecf7b3a6f7044df749b` |
| `hypertrial_mentat-0.1.2.tar.gz` SHA-256 | `5cd5c6247968878ae4c341317bcb9be79b3d02a7fc29bfdd7e83746c34767ac7` |
| Cockpit runtime and verification source | `b76973438f3afe73e61fe037280c0a3c99f8b683` |
| Cockpit tree | `d3aeedad13689f10bf34cf0b9a7eff1b277b783c` |
| Runtime | macOS 27.2.1, Python 3.12.14, Node 26.10.0, pnpm 10.29.3, Codex CLI 0.153.4 |
| Docker test runner | Unshared ARM64 Colima profile `mentat`, context `colima-mentat`, Alpine `sha256:4b7ce07002c69e8f3d704a9c5d6fd3053be500b7f1c69fc0d80990c2ad8dd412` |

The artifacts are retained under `dist/mentat-qualification/d7931bfa425163f78f3541dedb9430318799251d/` in the Mentat qualification checkout. `uv build --no-sources --offline` reproduced both files byte for byte from the clean frozen checkout. `scripts/check-release-artifacts.sh` passed for wheel and sdist with the checkout's Python environment on `PATH`. The installed wheel answered stdio v1 with all 14 advertised methods and all 12 capabilities required by Duke. The suite compared all 51 packaged Python modules with the committed source and installed files.

## Clamp evidence

Run `pnpm exec tsx scripts/smoke.mts --live-codex` in Cockpit with `MENTAT_BIN` pointing at the installed wheel. The live repair used `gpt-5.6-terra` at medium effort. The scope used contract digest `f00b8041aa8afbb39d9cef6ef3081d5a73f1d477c51145152f875645900627cc`. The demo contract does not declare source-mutation qualification.

| Evidence | Git revision | Run | Result at verification |
| --- | --- | --- | --- |
| Baseline | `2ee7ba90b84e582a8ca887eb63e1540d95c1c77d` | `b5f5a05559f14dbeaea80c3eb10d97c3` | Current failure, ineligible |
| Repaired candidate | `e504cb54f644ae495604c29d818d52edcf8b9b3c` | `80b9011a4ea648b38a05c4edef86c18d` | Current pass, eligible, acceptance recorded |

- Acceptance receipt SHA-256 `c1e41965d35c6e21391c46c016533a87cd9af3ed96c3d8b0437ec7ea9c732832`, recorded by the smoke's explicit decision flow with `cockpit_local_operator` local-session provenance.
- Exported manifest SHA-256 `669c6cdf987e3f8c38c629a4cf3237c0862be4824c8ea752527e354d5bdb4015`, equal to the repaired run's stored manifest.
- The retained run bundles, acceptance receipt, and export are in the local `output/mentat-pair/b769734/` evidence directory.
- The first Docker attempt stopped before the baseline because the context and Colima spelled the same socket differently. The passing retry used the exact endpoint reported by Colima with guest host mounts checked as absent.

## Gates

| Check | Outcome |
| --- | --- |
| Mentat focused bridge and review regressions | 24 tests passed. Independent re-review found both issues resolved. |
| Mentat `scripts/verify-fast` | Passed. |
| Mentat `scripts/verify` | 2,339 passed, 53 documented skips on macOS. Skips cover Lean, upstream replay mirrors, and the Linux-only checker. |
| Mentat `scripts/verify-worker` | 45 passed, zero skips, on the dedicated Linux worker with trusted support revision `0f3af1cdb731ae383e3f7211ccee5eecad28fedd`. The first attempt reached its deadline. The retry retained the same candidate, checker inputs and test set. |
| Cockpit `scripts/verify-fast` and `scripts/verify` against installed wheel | Independent verifier passed 62 unit and integration tests, build, and 26 browser tests. |
| Installed deterministic clamp | Passed with real Mentat and Git and fixture-driven coding. Covered stale-candidate refusal and exact host consent. |
| Live Docker smoke and export | Passed with the pinned wheel and unshared Docker runner. |

For changes to stdio v1, verifier identity, or acceptance behavior, update the owning contract and fixtures first. Run the affected repository gates, then the deterministic and live pair checks against the intended artifacts. Record a new pair only after those checks pass. Keep earlier evidence and receipts with their original revisions.

## Read-only monitoring follow-on

Cockpit `f5780e0964a30783c4f69be172f768abab083ac2` was independently verified
with the same installed Mentat wheel. Both `scripts/verify-fast` and
`scripts/verify` passed. The full gate covered type checks, the production
build, 68 unit and integration tests with zero skips, and 27 browser tests.
The installed-wheel tests exercised the stdio clamp and a real saved-session
loopback adapter. Additional tests covered snapshot eviction, elapsed expiry,
server replacement, secret redaction, and navigation across a short page.

Enable the read-only view with the [saved-session setup](../README.md#optional-mentat-session-monitoring).
Pad WORK-33 records the follow-on. The live Docker evidence above remains
bound to the initial paired Cockpit revision and wheel.

## Host replay during branch review

On Cockpit `edef6a380e8e1c343d1728ef7a210b86f1b9f293` with the pinned wheel above,
`pnpm exec tsx scripts/smoke.mts` reproduced the host baseline violation in a
fresh disposable repository (`2658261774074e4f9908aeaa0f18e214`). The native
Codex `0.153.4` sandbox and no-inference thread initialization passed. The
original real Codex repair, `e504cb54f644ae495604c29d818d52edcf8b9b3c`, then
passed under a fresh host approval using `scripts/smoke.mts --resume-data` and
an isolated SQLite backup of the qualified smoke session. Both the sandbox
probe and the replay ran without a new model request.

The host repair run is `b7ca8497eeda485f8334a2e4b95ab8c4` with contract digest
`114ec5b67cc7849b7315afa5c6d417b77b72d0f9084917819c9308a4b20542d2`. Exported
manifest SHA-256 is `38db71965da0e0393d082fd24388559b7e8ba33ef199259917e0992b27960f9b`.
Acceptance receipt SHA-256 is `874468f7d069e3954ed5aa9dcbc6b95907124c543b96770a2102046119f27f72`.
Retained manifests and logs are in `output/repo-change-review-qualification/`.
The final branch review also checked that Cockpit labels proof status as recorded
and identifies qualification details omitted by the read-only view.

## Local Control Panel Qualification

The redesigned Cockpit working tree based on `1e79be1` was tested against
the same installed Mentat wheel from `d7931bf`. This record describes the
local build and disposable test state.

| Check | Observed result |
| --- | --- |
| Cockpit full gate | Typecheck, production build, 80 unit and integration tests, and 52 browser tests passed. |
| Clamp, live Codex and Docker | The baseline reported a violation. Codex repaired the disposable app, Cockpit captured the candidate, and Mentat verified, accepted, and exported it. Accepted run `fb3efcdc753b48348b8e5cf11ebf9406`. |
| Production browser pilot | Navigated all seven project views at 1440 × 900, 1280 × 800 and 320 CSS px. Inspected the contract at actual 200% Chromium zoom. During a real bridge outage, the inspector retained immutable provenance and withheld current applicability. Restored the bridge and downloaded the accepted evidence. |

The current bridge does not supply
separate formal execution locations. Screen-reader usability and later
assurance and monitoring phases remain outside this qualification.

### Review Follow-Up

The final Cockpit completion gate passed typecheck, production build, 80
unit and integration tests, and 53 browser tests. The reconnect tests cover
recovery after a failed snapshot and withheld eligibility during an outage.
