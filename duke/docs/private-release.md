# Private source prerelease

This packet identifies the current `main` pair as the release candidate for private evaluation; it is not a promotion or a qualification result. The Mentat values come from Mentat PR #91 (merged as `f981c6f`; build record in the operator's reports, reproduced byte for byte with `uv build --no-sources --offline`) and are the `MENTAT_*` constants in `scripts/release-pair.mjs`. Record the Cockpit commit when the packet is generated.

| Release candidate input | Value |
| --- | --- |
| Cockpit | This PR's merge commit, as recorded in the generated manifest |
| Mentat source commit | `f981c6f335cd8a3b52891871ce775c381c9c1458` (tree `87161596c3b7c8da2435520356dac4a7477a7acc`) |
| Mentat `uv.lock` SHA-256 | `327bf76a700e5ca5d09bdd3f008ba5a99c86fff129ad7c8f0be82513233c5fd2` |
| Mentat wheel | `hypertrial_mentat-0.1.3.dev0-py3-none-any.whl` |
| Mentat wheel SHA-256 | `fceba2cc83be958f6903858e33d57fb08d58daffbf017219f4471580d316adee` |
| Codex CLI | 0.159.0 |

Until the owner completes the checks below and explicitly approves cutover, continue recommending the **Qualified (internal)** pair in [mentat-pairing.md](mentat-pairing.md): Cockpit `b76973438f3afe73e61fe037280c0a3c99f8b683` with Mentat `d7931bfa425163f78f3541dedb9430318799251d`. That record is historical. Preserve it and its evidence.

## Superseded: b2d0df1 pair (2026-11-28)

Mentat `b2d0df162b423eff2736aefc67f5def9508347ff` (tree `17da43943bcb9bcf6cb23014786c41d04d923dcf`, wheel SHA-256 `8e2c2fa13afba317ce21ab194312554b25198a83fa37fd56166f688adeb3f069`) was paired with Cockpit `14f1f8530834601a5564e84145299a818e1eb035` for the Titanic dry run and Track B on 2026-11-28. It is superseded because its Codex-only agent backend is rejected for API-key auth in the owner's organization, so Spec Graph analysis cannot run on it, and because Mentat #91 lets reviewed spec drafts reach acceptance. The record of that pair is `docs/qualification/2026-11-28-titanic-main-pair.md`.

## Superseded: RC2 pair (2026-11-28)

The RC2 pair is superseded by this release candidate. The owner decided to unify Codex on 0.159.0 for every profile and to re-pin normal mode. The RC2 values, as they stood in `scripts/release-pair.mjs` before the re-pin, are:

| RC2 input | Value |
| --- | --- |
| Mentat source commit | `c3c4324b4604f74d9876ac6ec9925ea75ab776c6` |
| Mentat source tree | `605dfe75094b7de1630b36b85b6853466230a1ff` |
| Mentat `uv.lock` SHA-256 | `579cdb6bc6f0b63c05c8ada50124e0e198ee03c05f861bba14eeacd74d518595` |
| `hypertrial_mentat-0.1.2-py3-none-any.whl` SHA-256 | `a378542a2eb55b7666a3f1ff52854f27bec837e97382ce86d0c0cbdaa5f5c3fb` |
| Codex CLI | 0.153.4 |

The RC2 Cockpit commit is not recorded in this repository. `setup` and `up` now reject any manifest whose Codex pin is not 0.159.0, so an existing RC2 or 0.153.4 profile fails with `Codex must be 0.159.0 for every profile`. Do not edit its `profile.json`. Rebuild instead:

1. Put Codex 0.159.0 on `PATH` and confirm `codex --version` prints `codex-cli 0.159.0`.
2. Check out the release commit cleanly, with no untracked files.
3. Generate a new manifest outside the checkout: `node scripts/release-pair.mjs <full-cockpit-head-commit> "$MENTAT_WHEEL" > /private/path/release-pair.json`.
4. Run `node scripts/cockpit-local.mjs setup --manifest /private/path/release-pair.json --wheel "$MENTAT_WHEEL" --mentat-source "$MENTAT_SOURCE" --repo "$REPO" --profile /private/path/new-profile`, using a new profile path.
5. Run `node scripts/cockpit-local.mjs up --profile /private/path/new-profile`.

Keep the old profile as a recovery archive. Do not copy saved state into the new profile.

## Prepare the packet

After committing the candidate, check out its exact full commit with a clean tracked and untracked tree. Obtain the pinned Mentat wheel from approved private assets. Generate the manifest outside the checkout (redirecting into the checkout would make it dirty):

```sh
node scripts/release-pair.mjs <full-cockpit-head-commit> "$MENTAT_WHEEL" > /private/path/release-pair.json
```

The generator requires the full current HEAD, a clean checkout, and the pinned wheel checksum. It records the commit, tree, lockfile hash, runtime and image pins, without embedding the wheel path or secrets. A failure produces no manifest on stdout; remove any empty redirected file. Independently review the manifest and publish the source tag, manifest and wheel only through approved private prerelease assets. A manifest is identification, not a signature or proof of qualification. Do not include local state, logs, launch tokens, credentials, approvals, or evidence bundles in release assets.

For this release candidate, confirm the manifest's Mentat commit is on public `main` and the wheel was built from that exact clean revision. Use the manifest checksum to identify the candidate wheel.

## Install and isolate

Use the launcher for Titanic. `setup` checks source and wheel identity, installs Cockpit from its frozen lockfile, and stages the locked Mentat environment and web build together. A failed setup keeps the last completed profile selected. Each release manifest has a separate private workspace. `up` rechecks the installation and starts Cockpit in the foreground. Use the same profile for `setup` and `up`. [RC2 launcher commands](../README.md#private-rc2-launcher)

### Manual install

1. Obtain the source tag, manifest, and wheel from the approved private prerelease. Verify the tag against the trusted release channel and check `git rev-parse HEAD` and `git rev-parse HEAD^{tree}` against the manifest. Check the checkout is clean and verify `shasum -a 256 pnpm-lock.yaml` against `cockpit.pnpmLockSha256`.
2. Verify the wheel with `shasum -a 256 "$MENTAT_WHEEL"` against `mentat.wheelSha256` before installing it. Use the pinned Mentat source commit and lockfile from the manifest to install dependencies as in the [source setup](../README.md#source-setup); check its `uv.lock` SHA-256 first. Use Node 26.10.0, pnpm 10.29.3, Python 3.12.14 and Codex CLI 0.159.0. Install Cockpit with `pnpm install --frozen-lockfile` and `pnpm build`.
3. Set `MENTAT_BIN` to the installed wheel executable and set `COCKPIT_DATA_DIR` to a **new, empty, private directory**. Use a separate loopback `PORT` when another instance is running. Start `pnpm start` and use its single-use launch link. Use disposable projects for evaluation. Never point the prerelease at real saved state, approvals or evidence; do not overwrite or replace them.
### Prepare Docker

Use a dedicated Colima profile with host mounts disabled, such as `colima start mentat --runtime docker --vm-type vz --mount none --cpu 4 --memory 6 --disk 20`. Verify that the guest has no host mounts. Pass the context name to `setup --docker-context` if it differs from `colima-mentat`. For a manual start, set `MENTAT_DOCKER_CONTEXT` in the service's environment. Prepare the images in that same context because Mentat runs with `--pull never`.

```sh
export MENTAT_DOCKER_CONTEXT=colima-mentat
docker --context "$MENTAT_DOCKER_CONTEXT" pull alpine@sha256:4b7ce07002c69e8f3d704a9c5d6fd3053be500b7f1c69fc0d80990c2ad8dd412
docker --context "$MENTAT_DOCKER_CONTEXT" image inspect alpine@sha256:4b7ce07002c69e8f3d704a9c5d6fd3053be500b7f1c69fc0d80990c2ad8dd412
docker --context "$MENTAT_DOCKER_CONTEXT" pull 127.0.0.1:5500/titanic-verify@sha256:5e26c7620039317b434f84e90a9e51e399510cdef204e773796b5df6bfc19b1d
docker --context "$MENTAT_DOCKER_CONTEXT" image inspect 127.0.0.1:5500/titanic-verify@sha256:5e26c7620039317b434f84e90a9e51e399510cdef204e773796b5df6bfc19b1d
```

Confirm each inspected image matches its manifest digest. Titanic's image is a separately provisioned private artifact. Its local registry must be reachable by the selected Docker context. A rehearsal requires the pinned image and Docker runner.

## Record the first Titanic verdict

1. Register the intended Titanic checkout using `setup --repo /absolute/path/to/titanic`. Start the selected Docker context and make the pinned Titanic image available in that context. Use `up` to open the project's Contract.
2. Read **Mentat Readiness**. If it reports a problem, address the detail and select **Check Again**. In **Review Contract**, inspect the claims and match the full base, runner, and digest in **Exact Scope**. Inspect **Verification Inputs** and explicitly select **Approve Contract** for the reviewed scope.
3. In **Baseline Verification**, select **Verify Baseline** once the check is ready and the contract is approved. In **Assurance**, wait for the recorded verdict and inspect the evaluation, formal checks, behavior checks, qualification, and scope. Record the run ID and outcome. Retry readiness after any Docker change.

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
