# Private source prerelease

This packet identifies the current `main` pair as the release candidate for private evaluation; it is not a promotion or a qualification result. The Mentat wheel is built from the Duke commit with `uv build --wheel --no-sources --offline`. `scripts/release-pair.mjs` computes the wheel and `uv.lock` SHA-256 values at release time and records them in the manifest, so the repository pins no Mentat values. Record the Duke commit when the packet is generated.

| Release candidate input | Value |
| --- | --- |
| Duke | This PR's merge commit, as recorded in the generated manifest |
| Mentat source commit | This Duke commit. The monorepo holds both, so the manifest's `mentat.sourceCommit` and `sourceTree` equal `duke.commit` and `duke.tree`. |
| Mentat `uv.lock` SHA-256 | Computed at release time into `mentat.uvLockSha256` |
| Mentat wheel | Filename recorded in `mentat.wheel`; its identity must equal the in-tree build of this checkout |
| Mentat wheel SHA-256 | Computed at release time into `mentat.wheelSha256` |
| Codex CLI | `mentat.identity.codex`, read from the wheel |

Until the owner completes the checks below and explicitly approves cutover, continue recommending the **Qualified (internal)** pair in [mentat-pairing.md](mentat-pairing.md): Duke `b76973438f3afe73e61fe037280c0a3c99f8b683` with Mentat `d7931bfa425163f78f3541dedb9430318799251d`. That record is historical. Preserve it and its evidence.

## Superseded: RC2 pair (2026-11-28)

The RC2 pair is superseded by this release candidate. The owner decided to unify Codex on the version pinned in `mentat-pair.json` for every profile and to re-pin normal mode. The RC2 values, as they stood in `scripts/release-pair.mjs` before the re-pin, are:

| RC2 input | Value |
| --- | --- |
| Mentat source commit | `c3c4324b4604f74d9876ac6ec9925ea75ab776c6` |
| Mentat source tree | `605dfe75094b7de1630b36b85b6853466230a1ff` |
| Mentat `uv.lock` SHA-256 | `579cdb6bc6f0b63c05c8ada50124e0e198ee03c05f861bba14eeacd74d518595` |
| `hypertrial_mentat-0.1.2-py3-none-any.whl` SHA-256 | `a378542a2eb55b7666a3f1ff52854f27bec837e97382ce86d0c0cbdaa5f5c3fb` |
| Codex CLI | 0.153.4 |

The RC2 Duke commit is not recorded in this repository. `setup` and `up` now require each manifest to carry its `mentat.identity`, so an existing RC2 profile fails with `Invalid release manifest`. Do not edit its `profile.json`. Rebuild instead:

1. After `uv sync --locked` at the repository root, read the Codex version from `.venv/bin/mentat --version --json`, put that Codex CLI on `PATH`, and confirm `codex --version` prints `codex-cli <that version>`.
2. Check out the release commit cleanly, with no untracked files.
3. Generate a new manifest outside the checkout: `node scripts/release-pair.mjs <full-duke-head-commit> "$MENTAT_WHEEL" > /private/path/release-pair.json`.
4. Run `node scripts/duke-local.mjs setup --manifest /private/path/release-pair.json --wheel "$MENTAT_WHEEL" --repo "$REPO" --profile /private/path/new-profile`, using a new profile path. The launcher builds the Duke checkout that contains it, so run it from that checkout.
5. Run `node scripts/duke-local.mjs up --profile /private/path/new-profile`.

Keep the old profile as a recovery archive. Do not copy saved state into the new profile.

## Prepare the packet

After committing the candidate, check out its exact full commit with a clean tracked and untracked tree. Obtain the Mentat wheel built from this commit from approved private assets. Generate the manifest outside the checkout (redirecting into the checkout would make it dirty):

```sh
node scripts/release-pair.mjs <full-duke-head-commit> "$MENTAT_WHEEL" > /private/path/release-pair.json
```

The generator requires the full current HEAD, a clean checkout, and a wheel whose identity equals the in-tree build of that checkout. Run `uv sync --locked` at the repository root and build the wheel from this commit with `uv build --wheel --no-sources --offline` first. It records the commit, tree, the `uv.lock` and wheel SHA-256 values computed now, the Mentat identity the wheel reports, and the runtime and image pins, without embedding the wheel path or secrets. A failure produces no manifest on stdout; remove any empty redirected file. Independently review the manifest and publish the source tag, manifest and wheel only through approved private prerelease assets. A manifest is identification, not a signature or proof of qualification. Do not include local state, logs, launch tokens, credentials, approvals, or evidence bundles in release assets.

Confirm the manifest's commit is on public `main` and the wheel was built from that exact clean revision. Use `mentat.wheelSha256` in the manifest to identify the candidate wheel.

## Install and isolate

Use the launcher. `setup` checks source and wheel identity, installs Duke from its frozen lockfile, and stages the locked Mentat environment and web build together. A failed setup keeps the last completed profile selected. Each release manifest has a separate private workspace. `up` rechecks the installation and starts Duke in the foreground. Use the same profile for `setup` and `up`. [RC2 launcher commands](../README.md#private-rc2-launcher)

Cockpit-era state is not read or migrated: `cockpit.sqlite`, `refs/cockpit/tasks`, `cockpit/<id>` branches, and journal entries with actor `cockpit_local_operator` are ignored. Start fresh with a new, empty state directory (a new profile, or a new `DUKE_DATA_DIR` for a manual install) and leave the Cockpit data where it is.

### Manual install

1. Obtain the source tag, manifest, and wheel from the approved private prerelease. Verify the tag against the trusted release channel and check `git rev-parse HEAD` and `git rev-parse HEAD^{tree}` against the manifest. Check the checkout is clean and verify `shasum -a 256 pnpm-lock.yaml` against `duke.pnpmLockSha256`.
2. Verify the wheel with `shasum -a 256 "$MENTAT_WHEEL"` against `mentat.wheelSha256` before installing it. Mentat is this same commit: check its `uv.lock` SHA-256 against `mentat.uvLockSha256` first. Use Node 26.10.0, pnpm 10.29.3, Python 3.12.14 and the Codex CLI in `mentat.identity.codex`. Install Duke in `duke/` with `pnpm install --frozen-lockfile` and `pnpm build`.
3. Set `MENTAT_BIN` to the installed wheel executable, `DUKE_MENTAT_IDENTITY` to the manifest's `mentat.identity` as JSON, and `DUKE_DATA_DIR` to a **new, empty, private directory**. Use a separate loopback `PORT` when another instance is running. Start `pnpm start` and use its single-use launch link. Use disposable projects for evaluation. Never point the prerelease at real saved state, approvals or evidence; do not overwrite or replace them.
### Prepare Docker

Start the runner in **Setup**. Mentat's `runner start` creates the dedicated Colima profile `mentat-runner` with host mounts disabled, uses its Docker context `colima-mentat-runner`, and checks that the guest has no host mounts. Build each project image in **Setup**. Mentat runs with `--pull never`, so the images must already exist in that context. To prepare the demo image by hand:

```sh
docker --context colima-mentat-runner pull alpine@sha256:4b7ce07002c69e8f3d704a9c5d6fd3053be500b7f1c69fc0d80990c2ad8dd412
docker --context colima-mentat-runner image inspect alpine@sha256:4b7ce07002c69e8f3d704a9c5d6fd3053be500b7f1c69fc0d80990c2ad8dd412
```

Confirm each inspected image matches its manifest digest.

## Operator checks

Private prerelease publication does not require an operator study. Before cutover, the owner can exercise the candidate from private assets in isolated disposable state and record the date, candidate commit/tree, wheel hash, environment, results, observations, blockers and their implications in the private evaluation record. Review all 16 synthetic states at `/design-preview` and the following P0 workflows with real or controlled disposable inputs:

1. Inspect the exact contract target, scope and assumptions, and approve it deliberately.
2. Verify a baseline and identify its result, provenance and reproduction information.
3. Capture a candidate, verify it, review eligibility, explicitly accept, and export its evidence.
4. Inspect mixed passing, failing, skipped and unavailable results without treating them as overall success.
5. Disconnect and reconnect the bridge; confirm current applicability and acceptance are withheld during outage and recover honestly.
6. Inspect project, base, candidate, contract and run identity before decisions; reject stale or changed scope.
7. Navigate history and distinguish historical evidence and acceptance from current authority.
8. Inspect and compare exact recorded evidence. Defer and resume a disposable evaluation, reject a separate one, and recover the original receipt after an interrupted response. Confirm that an incomplete or older wheel is rejected during initialization before operational requests.

Manually check VoiceOver and keyboard use on the candidate: navigation and focus order, control names, roles and states, status announcements, dialog entry and return, and completing approval and acceptance without a mouse. Inspect at 1440 × 900, 1280 × 800 and 320 CSS px, at actual 200% desktop browser zoom, and with reduced motion enabled. Record results, failures, untested areas and their implications; automated tests do not establish screen-reader usability. Record relevant automated and real pair checks too. Missing prerequisites and inconclusive checks remain unverified. The owner decides whether the evidence supports cutover and retains control of every actual workspace approval.

## Cutover and rollback

Cutover is a separate decision by the owner after the pending pins are filled and the checks above are reviewed. Until then the Qualified (internal) pair stays the recommendation. Before cutover, stop the existing service and preserve a verified recovery archive of the currently running source, wheel, data directory, connected repositories, and evidence. Record the selected source, wheel, configuration and recovery point. Start the release candidate with a new, empty, private data directory; do not migrate or share saved state between pairs or copy evaluation state into it. Start only one process against a data directory. Confirm the selected pair before use.

For private recovery, stop the RC2 service and restore the preserved previous source, wheel, configuration and data from the verified archive as a separate environment. Retain RC2 data and evidence separately for review. Never erase or overwrite approvals, receipts, evidence, or candidate work as part of recovery.
