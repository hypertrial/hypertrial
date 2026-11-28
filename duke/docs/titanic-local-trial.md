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
