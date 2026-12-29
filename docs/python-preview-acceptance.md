# Hypertrial Python developer preview

One developer on an Apple Silicon Mac can give their existing coding agent a behavior to remember, check it after a change and retrieve the evidence from a fresh session. The preview supports one cooperative Python repository at a time.

Implementation after [#339](https://github.com/hypertrial/hypertrial/pull/339) was approved on 28 December 2026. The owner authorized the [v2.0.0-alpha.1 source prerelease](python-alpha.md) after the prepublication checks below. Paid model use, external evaluation, stable release and enforcement remain on hold. All 24 [full v2 requirements](https://github.com/hypertrial/hypertrial/blob/49bd5badeaba1c209c68192be564f3f0de69bb49/docs/v2-acceptance.md), their thresholds and existing protections stay in force.

## What the developer should see

Use a small synthetic queue bundled with the source. Its existing test checks that a full queue raises the expected exception. The extra check records that rejection preserves the contents. These are illustrative outcomes to demonstrate on three commits.

| Commit | Existing test | Recorded behavior | What a fresh session can say |
| --- | --- | --- | --- |
| A · Working | Pass | Queue stays at one item | The check passed on A. |
| B · Regression | Pass | Expected one item, observed two | The queue changed before raising the expected exception. |
| C · Repair | Pass | Queue stays at one item | C passes again. The earlier mismatch remains inspectable on B. |

Label each result **Observation from an unapproved draft**. Show the selected test, expected and observed behavior, revision, evidence link and any missing support. Keep the intent and source holds visible. A passing example cannot approve a requirement. A mismatch cannot enter the signed inbox or authorize notification, publication or blocking.

## In scope

- Explicit local checks with an existing coding agent, one draft or a bounded bundle, and named tests or a complete pytest collection. Hypertrial makes no model requests and requires no separate model credentials.
- A pinned Rust source build with the embedded review UI. Contributors retain all verification tools. Preview users do not need Duke, the v1 environment, Node, pnpm or Playwright.
- A recorded, read-only walkthrough without a runner, plus a separate runnable synthetic example and a real cooperative Python checkout. The guide must work without the external waiting-queue repository.
- The current approved Colima profile with one isolated job at a time. Pin source, image, harness, draft and receipts. Keep execution offline. Installation downloads need separate authorization where applicable.
- A short privacy and recovery guide covering evidence location, agent access, isolation limits, backups, rollback and removal. No telemetry or automatic sharing.

## Implementation sequence and acceptance evidence

### 1. Prove the three-commit journey first

**Base** — The merge at `c6abbb1d` has the verified tree `91d38b58`. Run a small source-build check in parallel to expose installation problems early.

Reuse [onboarding](https://github.com/hypertrial/hypertrial/blob/49bd5badeaba1c209c68192be564f3f0de69bb49/engine/crates/cli/src/onboard.rs#L147) and its [stored report](https://github.com/hypertrial/hypertrial/blob/49bd5badeaba1c209c68192be564f3f0de69bb49/engine/crates/cli/src/onboard/persistent.rs#L173). Today the report keeps the draft proposed, the findings list empty and the review held. Keep these rules. Read the stored result and verified trace log to show a separate observation. Extend [history reads](https://github.com/hypertrial/hypertrial/blob/49bd5badeaba1c209c68192be564f3f0de69bb49/engine/crates/cli/src/review/replay.rs#L75) to return earlier observation details to the next agent. Reuse the same information in the local UI.

Compare only the same check and behavior across pinned first-parent revisions. Fixed draft IDs alone cannot prove equivalence. If a draft, check, environment or predecessor changes, identify the gap and avoid claiming a repair. An identical review request should reopen verified evidence. A failed or partial write must offer safe retry or explicit abandonment without discarding history.

**Evidence** — Keep the three commits, selected test IDs, draft, image, check and log digests, independent negative control and witness results, and JSON and UI output. Start a fresh session at C without prior chat. Require it to locate B, explain the difference, retrieve the check and describe what remains unapproved. Exercise stale inputs, an altered log, skipped tests, broken controls, a missing witness, a changed draft and an interrupted run. Each must disclose what is unavailable. Stop here if the demonstration cannot distinguish the regression and repair.

### 2. Make installation and exploration independent of developer tooling

**Dependency** — Use the verified example from step 1 to create the walkthrough. Test the build path from a clean Apple Silicon checkout. The proposed build is `cd engine && cargo build --release --locked -p hypertrial-cli --bin hypertrial`.

Check that all embedded assets come from that checkout. Offer `hypertrial doctor` to distinguish prerequisites for reading evidence from prerequisites for running checks. Give precise recovery instructions for missing tools, an unavailable profile, an incorrect image or an occupied runner. Never change host settings automatically.

Offer `hypertrial demo` as a clearly labelled prerecorded walkthrough of A, B and C. Use public synthetic data only. Keep the walkthrough read-only, with no owner session, execution, credentials or VM access.

**Evidence** — Record a clean build transcript, runtime dependencies, binary digest and launch. Demonstrate the walkthrough with the runner stopped and model credentials absent. Verify the walkthrough cannot mutate evidence. Independently validate the Python image build and the pinned offline execution path. A pre-existing local image cannot establish clean installation.

### 3. Remove manual setup from normal use

**Dependency** — Steps 1 and 2 provide the engine path and working prerequisites. Proposed thin commands wrap the existing CLI and JSON operations.

| Proposed command | Expected outcome |
| --- | --- |
| `hypertrial init` | Identify this checkout and create private state outside it. Let the agent supply one draft and selected tests. |
| `hypertrial review` | Resolve the commit, predecessor and stored inputs, validate all pins and run explicit checks serially. Report observations and holds. |
| `hypertrial open` | Open the current local review with the difference, linked claim, prior evidence and limits. |

Keep paths and digests available for inspection. No manual digest copying, broad directory scan, background daemon, database migration or new approval channel. Use the existing protected owner path for any personal action. Never run target code on the host.

**Evidence** — Follow the quickstart on the bundled example and one real cooperative repository. Compare CLI, JSON and browser views. Check wrong checkouts, missing prerequisites, changing commits, restart, recovery and separation from older stores. Confirm no provider, telemetry or external report requests occur.

### 4. Qualify the source prerelease

**Dependency** — Freeze a candidate commit after independent engineering review. Reopen affected checks if its code or guide changes. Keep an evidence record for each item below.

- [ ] Build and launch a clean Apple Silicon installation with a fresh source tree, empty application and dependency state, and documented prerequisites.
- [ ] The no-VM walkthrough and the live three-commit journey both work and are clearly distinguishable.
- [ ] Verify a private multi-claim review across two adjacent pinned commits. Check every expected unit, integration, property and solver case, including every parameterization. Require no skipped cases and reopen the results in a fresh process.
- [ ] Independently inspect the recording and stored review at 125% zoom, on narrow screens and with the keyboard.
- [ ] Missing evidence, interrupted writes, rollback and removal are exercised on disposable copies. Verify older evidence is preserved.
- [ ] Independent reviewers and a separate verifier check the exact revision. Record hosted CI, `make check`, `scripts/verify`, v2 UI and applicable isolated tests, with all skips and limitations.
- [ ] Prepare source and dependency pins, known issues, privacy and recovery instructions, and prerelease notes. Publish only after all required checks pass. Keep all private project information out of the release.

### 5. After the alpha

- [ ] Install the exact released source locally and verify that one command opens the completed private review.
- [ ] A real maintainer uses a supported Python checkout and a fresh coding-agent session without copying internal pins.
- [ ] A second developer follows the guide unassisted. Record the steps, time, errors and any help needed. Obtain permission before contacting anyone or sharing materials.

Both human sessions are pending. Test callbacks cannot substitute for either participant. The owner authorization covers this single alpha. Future publication decisions remain separate.

## Outside the preview

Keep Go, Lean, signed reviewers, global ranking, weekly policy, scheduling, paid providers, external reporting and enforcement outside the supported path. Retain the existing capabilities for full v2. Defer smaller VM profiles, signed distribution, Homebrew, automatic updates and SQLite. Leave sealed cases and comparative studies untouched. Make no claims of superiority over tests or coding agents.

## One-command local walkthrough

From the Hypertrial root, `make preview` should open the existing v2 review UI on the prerecorded synthetic queue. Serve only the bundled read-only review and its claim and history on a private loopback port. Keep the recording visibly distinct from a live review. Do not discover projects, access owner state, run a target, start services beyond the foreground listener or require model credentials. Keep `hypertrial demo` JSON and `make dev` unchanged.

Verify the single command on Apple Silicon without shell setup. Check the printed fallback link, claim details, earlier mismatch and repair, refused writes, failed startup and listener shutdown after interrupt and termination. Keep this extension out of the automated gates.
