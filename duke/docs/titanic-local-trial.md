# Local Titanic trial

Use a clean, committed Cockpit checkout, a clean Mentat checkout and a wheel built from that Mentat commit. Use Node 26.10.0, pnpm 10.29.3, Python 3.12.14 for Mentat, and Codex 0.159.0 on `PATH`. The launcher and native task readiness check this version for every profile. Native task launch also requires the sandbox probe to pass. Keep the trial profile, wheel and state outside the application checkouts.

```sh
node scripts/release-pair.mjs --local-titanic-trial "$COCKPIT_COMMIT" "$MENTAT_WHEEL" "$MENTAT_SOURCE" "$WHEEL_SHA256" > "$PAIR_MANIFEST"
node scripts/cockpit-local.mjs setup --manifest "$PAIR_MANIFEST" --wheel "$MENTAT_WHEEL" --mentat-source "$MENTAT_SOURCE" --repo "$TRIAL_REPO" --profile "$TRIAL_PROFILE" --port 4359
node scripts/cockpit-local.mjs up --profile "$TRIAL_PROFILE"
```

Start with a disposable, clean Titanic checkout with no Git remotes. In Requirements, select **Enable Analysis**. Cockpit displays source inventory, generated requirements, claim links, findings and gaps. A selected draft requirement can receive a clarification while its producer is available. The receipt records queueing. After the previous producer confirms closure, advancing the committed base starts a new scoped analysis and retains the old view. An interrupted producer with unknown worker state requires investigation before another base can start. Its private `producer.log` is under the profile’s `state/<manifest digest>/spec-graph/` directory.

Repairs require an approved current contract. The operator can supply exact file paths under **Allow Isolated Repairs** when enabling analysis. Mentat retains proposals and evidence for review. Use Cockpit’s verification and acceptance workflow for a captured task candidate. Mentat repair proposals remain in the Mentat session. For source-only onboarding, leave repair paths empty.

For the CLI arm, invoke the same wheel with `mentat --state "$TRIAL_STATE" trial-run --repo "$TRIAL_REPO" --base "$TRIAL_BASE" --request-id "$TRIAL_REQUEST"`. Add `--integration-file` with a path in a private directory when a session should stay available for clarification. Use a separate state directory for each case and arm. Run Titanic’s detached gate and record the result separately from the pairing manifest. Follow Titanic’s `trial/PROTOCOL.md` for the controlled comparison.

## Source-only base

Mentat refuses a rendezvous path under a group-writable ancestor ("untrusted directory ancestor"). Keep the trial profile, state, and source-only base under the home directory, not on a shared volume.

To analyze Titanic without its curated evidence, build the base from a Titanic commit:

1. Run `git archive <commit>`, excluding `.mentat/`, `openspec/`, `trial/` and `verification/`.
2. In `README.md`, also remove the repository-map rows that describe the excluded directories. Otherwise the generator treats them as a missing review baseline and defers.
3. Commit the result in a fresh repository with no remote, under a fixed author and committer identity and date (`GIT_CONFIG_GLOBAL=/dev/null`). This makes the base reproducible.
4. Confirm that `git status --porcelain --untracked-files=all` is empty.

## Codex configuration

Cockpit's Codex app-server inherits the launcher's environment. Pass a clean, per-profile Codex home with `CODEX_HOME="$TRIAL_CODEX_HOME" node scripts/cockpit-local.mjs up --profile "$TRIAL_PROFILE"`. That home holds a `config.toml` with no agents, hooks or MCP servers, plus the operator's own Codex sign-in. This keeps a global `~/.codex/config.toml`, such as its subagent roles or hooks, out of trial runs. Mentat receives a fixed four-variable environment, and its agent jobs use the Responses API, so Mentat does not read `CODEX_HOME`. Record the Codex home path, not its contents.

The clean `config.toml` must set `sandbox_mode = "workspace-write"` (or `default_permissions`). Codex 0.159.0 refuses Cockpit's `permissions.*` profiles otherwise, and Bounded Execution fails with "Codex app-server exited".

`cockpit-local.mjs up` opens the launch link in the default browser, because it sets `COCKPIT_OPEN_REPO` for every profile. Sessions are per host, not per port. Two profiles on `127.0.0.1` share one `cockpit_session` cookie, so signing into one signs out the other.
