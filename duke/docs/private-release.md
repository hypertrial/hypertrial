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

Use the launcher for Titanic. `setup` checks source and wheel identity, installs Cockpit from its frozen lockfile, and stages the locked Mentat environment and web build together. A failed setup keeps the last completed profile selected. Each release manifest has a separate private workspace. `up` rechecks the installation and starts Cockpit in the foreground. Use the same profile for `setup` and `up`. [RC2 launcher commands](../README.md#private-rc2-launcher)

### Manual install

1. Obtain the source tag, manifest, and wheel from the approved private prerelease. Verify the tag against the trusted release channel and check `git rev-parse HEAD` and `git rev-parse HEAD^{tree}` against the manifest. Check the checkout is clean and verify `shasum -a 256 pnpm-lock.yaml` against `cockpit.pnpmLockSha256`.
2. Verify the wheel with `shasum -a 256 "$MENTAT_WHEEL"` against `mentat.wheelSha256` before installing it. Use the pinned Mentat source commit and lockfile from the manifest to install dependencies as in the [source setup](../README.md#source-setup); check its `uv.lock` SHA-256 first. Use Node 26.10.0, pnpm 10.29.3, Python 3.12.14 and Codex CLI 0.153.4. Install Cockpit with `pnpm install --frozen-lockfile` and `pnpm build`.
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

Cutover is a separate decision by the owner after reviewing the checks. Stop the existing service and preserve a verified recovery archive of the previous source, wheel, data directory, connected repositories, and evidence. Record the selected source, wheel, configuration and recovery point. Start RC2 with a new, empty, private data directory; do not migrate or share saved state between pairs or copy evaluation state into it. Start only one process against a data directory. Confirm the selected pair before use.

For private recovery, stop the RC2 service and restore the preserved previous source, wheel, configuration and data from the verified archive as a separate environment. Retain RC2 data and evidence separately for review. Never erase or overwrite approvals, receipts, evidence, or candidate work as part of recovery.
