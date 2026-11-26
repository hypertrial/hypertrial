# Private source prerelease

This packet identifies a candidate for private evaluation; it is not a promotion or a qualification result. Continue recommending the [previous qualified pair](mentat-pairing.md), Cockpit `b76973438f3afe73e61fe037280c0a3c99f8b683` with the pinned Mentat wheel, until the owner completes the checks below and explicitly approves cutover. Preserve the prior pair and its evidence.

## Prepare the packet

After committing the candidate, check out its exact full commit with a clean tracked and untracked tree. Obtain the pinned Mentat wheel from approved private assets. Generate the manifest outside the checkout (redirecting into the checkout would make it dirty):

```sh
node scripts/release-pair.mjs <full-cockpit-head-commit> "$MENTAT_WHEEL" > /private/path/release-pair.json
```

The generator requires the full current HEAD, a clean checkout, and the pinned wheel checksum. It records the commit, tree, lockfile hash, runtime and image pins, without embedding the wheel path or secrets. A failure produces no manifest on stdout; remove any empty redirected file. Independently review the manifest and publish the source tag, manifest and wheel only through approved private prerelease assets. A manifest is identification, not a signature or proof of qualification. Do not include local state, logs, launch tokens, credentials, approvals, or evidence bundles in release assets.

For RC2, confirm the manifest's Mentat commit is on public `main` and the wheel was built from that exact clean revision. The RC1 wheel has the same package version. Use the manifest checksum to identify the candidate wheel.

## Install and isolate

1. Obtain the source tag, manifest, and wheel from the approved private prerelease. Verify the tag against the trusted release channel and check `git rev-parse HEAD` and `git rev-parse HEAD^{tree}` against the manifest. Check the checkout is clean and verify `shasum -a 256 pnpm-lock.yaml` against `cockpit.pnpmLockSha256`.
2. Verify the wheel with `shasum -a 256 "$MENTAT_WHEEL"` against `mentat.wheelSha256` before installing it. Use the pinned Mentat source commit and lockfile from the manifest to install dependencies as in the [source setup](../README.md#source-setup); check its `uv.lock` SHA-256 first. Use Node 26.10.0, pnpm 10.29.3, Python 3.12.14 and Codex CLI 0.153.4. Install Cockpit with `pnpm install --frozen-lockfile` and `pnpm build`.
3. Set `MENTAT_BIN` to the installed wheel executable and set `COCKPIT_DATA_DIR` to a **new, empty, private directory**. Use a separate loopback `PORT` when another instance is running. Start `pnpm start` and use its single-use launch link. Use disposable projects for evaluation. Never point the prerelease at real saved state, approvals or evidence; do not overwrite or replace them.
4. On macOS use a dedicated Colima profile with host mounts disabled, for example `colima start mentat --runtime docker --vm-type vz --mount none --cpu 4 --memory 6 --disk 20`. Verify its guest has no host mounts and select its `colima-mentat` Docker context using `MENTAT_DOCKER_CONTEXT`. Do not reuse a profile with host mounts. Mentat runs with `--pull never`, so prepare each pinned image in that same context before verification:

   ```sh
   docker --context "$MENTAT_DOCKER_CONTEXT" pull alpine@sha256:4b7ce07002c69e8f3d704a9c5d6fd3053be500b7f1c69fc0d80990c2ad8dd412
   docker --context "$MENTAT_DOCKER_CONTEXT" image inspect alpine@sha256:4b7ce07002c69e8f3d704a9c5d6fd3053be500b7f1c69fc0d80990c2ad8dd412
   docker --context "$MENTAT_DOCKER_CONTEXT" pull 127.0.0.1:5500/titanic-verify@sha256:5e26c7620039317b434f84e90a9e51e399510cdef204e773796b5df6bfc19b1d
   docker --context "$MENTAT_DOCKER_CONTEXT" image inspect 127.0.0.1:5500/titanic-verify@sha256:5e26c7620039317b434f84e90a9e51e399510cdef204e773796b5df6bfc19b1d
   ```

   Confirm each inspected image matches its manifest digest. Titanic's image is a separately provisioned private artifact, not a public image: its local registry must be reachable by the selected Docker context. An unavailable image blocks that rehearsal; do not substitute another image or host runner.

## Operator checks

Private prerelease publication does not require an operator study. Before cutover, the owner can exercise the candidate from private assets in isolated disposable state and record the date, candidate commit/tree, wheel hash, environment, results, observations, blockers and their implications in the private evaluation record. Review all 16 synthetic states at `/design-preview` and the following P0 workflows with real or controlled disposable inputs:

1. Inspect the exact contract target, scope and assumptions, and approve it deliberately.
2. Verify a baseline and identify its result, provenance and reproduction information.
3. Capture a candidate, verify it, review eligibility, explicitly accept, and export its evidence.
4. Inspect mixed passing, failing, skipped and unavailable results without treating them as overall success.
5. Disconnect and reconnect the bridge; confirm current applicability and acceptance are withheld during outage and recover honestly.
6. Inspect project, base, candidate, contract and run identity before decisions; reject stale or changed scope.
7. Navigate history and distinguish historical evidence and acceptance from current authority.
8. Inspect and compare exact recorded evidence. Defer and resume a disposable evaluation, reject a separate one, and recover the original receipt after an interrupted response. Verify that the older wheel still supports baseline verification and historical evidence while the newer controls are unavailable.

Manually check VoiceOver and keyboard use on the candidate: navigation and focus order, control names, roles and states, status announcements, dialog entry and return, and completing approval and acceptance without a mouse. Inspect at 1440 × 900, 1280 × 800 and 320 CSS px, at actual 200% desktop browser zoom, and with reduced motion enabled. Record results, failures, untested areas and their implications; automated tests do not establish screen-reader usability. Record relevant automated and real pair checks too. Missing prerequisites and inconclusive checks remain unverified. The owner decides whether the evidence supports cutover and retains control of every actual workspace approval.

## Cutover and rollback

Cutover is a separate decision by the owner after reviewing the checks. Stop the existing service, preserve a verified backup of its data directory and connected repositories, and record the selected source, wheel, configuration and rollback point. Keep evaluation and real data directories separate; never share mutable saved state between pairs or copy evaluation state over real state. Follow an explicitly approved migration procedure for any real state, preserving saved approvals and evidence. Start only one process against a data directory. Confirm the selected pair and inspect existing history and evidence before use.

For private rollback, stop the candidate service and return to the preserved qualified source and wheel and their prior configuration. Use the preserved original state only after confirming it has not been changed incompatibly; retain any candidate-era data and evidence separately for review. If compatibility is uncertain, leave both copies untouched and resolve recovery before restarting. Never erase or overwrite approvals, receipts, evidence, or candidate work as part of rollback.
