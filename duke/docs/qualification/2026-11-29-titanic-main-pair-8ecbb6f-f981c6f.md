# Titanic trial qualification packet: Hypertrial main pair (re-pinned)

> Pending record. It collects the macOS host evidence for the Titanic trial of Cockpit `8ecbb6f` with Mentat `f981c6f` (main pair): baseline run, Track A v2, Track B v2 and Track C v2. It makes no qualification claim. Requalify when pins, contracts, verifiers, policies or evidence change. Failed and superseded records stay in this packet. Predecessor: [2026-11-28-titanic-main-pair.md](2026-11-28-titanic-main-pair.md). Earlier pair records: [mentat-pairing.md](../mentat-pairing.md). Trial runbook: [titanic-local-trial.md](../titanic-local-trial.md).

**Status: Pending**

Prepared: 2026-11-29 (UTC). Owner: hypertrial owner. Independent reviewer: Unassigned (section 11). Pad ticket: none recorded in the sources. Blockers to any qualification claim: Linux worker gate Pending, Lean 4.31.0 Pending, independent reviewer Unassigned, managed Lima worker not running, no accepted spec in Track A. The recommended pair in `docs/private-release.md` (Cockpit `b76973438f3afe73e61fe037280c0a3c99f8b683`, Mentat `d7931bfa425163f78f3541dedb9430318799251d`) is unchanged by this packet.

Paths are relative to their checkout: Titanic `trial/…` is in the Titanic checkout, `reports/…` is in `/Volumes/Mac SSD/hypertrial/`, and `investigator/…` is in `~/.hypertrial-trial/trial-2026-11-29/`. Status terms (Recorded, Partial, Pending, Failed, Unassigned, trial states, Mentat states) are defined in the 2026-11-28 packet and used unchanged.

## 1. Scope

| Item | Value |
| --- | --- |
| Advertised scope | Titanic local trial on the Cockpit local profile, macOS host. Main pair Cockpit `8ecbb6f` with Mentat `f981c6f`: baseline run, Track A v2 (Spec Graph analysis), Track B v2 (lifecycle on main, delivered) and Track C v2 (18 cells, 6 cases × 3 arms). |
| Platform | macOS, Apple Silicon (`aarch64-apple-darwin` in the build record). The 2026-11-29 sources do not restate the OS version; the 2026-11-28 packet records 27.2.1. |
| Not in scope | Linux worker gate (Pending), Lean 4.31.0 proofs (Pending), read-only monitoring controls. |
| Supersedes | The main-pair records of the 2026-11-28 packet (section 13). |

## 2. Build inputs and digests

### 2.1 Cockpit and Titanic

| Input | Pinned value |
| --- | --- |
| Cockpit commit | `8ecbb6ff9675fd50f41f73b12cd246bb813e5b77` (cockpit#7 merge: re-pins `release-pair.mjs` to Mentat `f981c6f`). PR head `4309edbd2f66ac677683557729e32adc57529c65` has the same tree. |
| Cockpit tree | `eb48bcd1e1b593a9511f739ff9dc775c54517cd4` (`git rev-parse 8ecbb6f^{tree}` and `4309edb^{tree}`) |
| Cockpit `pnpm-lock.yaml` SHA-256 | `afdfc1653292aa575c7e53f4e1cc2c7f1c427f876aa75193fa20d7728ef4f57f` (same as 2026-11-28) |
| Titanic base, Tracks B and C | `52ca82c71764f121913297f54669c5461ca8f45b` (titanic#3 merge: baseline tests as subset, scope sentence, arm runner). The trial was prepared from it. |
| Titanic delivered commit | `b83d68bb0ef7ac5a6e6fd4e129bbe9eee60b4a50` (titanic#4 merge, Track B) |
| Titanic fixture | `d086adc56558a1b7f54caf3ad24471061ce00530` (2026-11-28 packet, section 2.1) |
| Track A base | `351326a23e6f608e9323adb21f7fcb221bf5d861`, source-only base `titanic-specgraph-21bdc81-r2` (same as 2026-11-28 run 4) |
| Trial manifest `investigator/manifest.json` SHA-256 | `a80471ad4da0b89b40e4fe2262d24d1cbbf7f482c14e94ba1a72096e585d5811` (replaces `525bc76a…`). Verified against the file. |
| Owner approval `owner-approval.md` SHA-256 | `7b0db4010ccd0cf4d9b1a9c09a568e37c98457d9dcfb2217b6e2435e97248ffd`. Transcribes chat approvals (section 10). |

### 2.2 Mentat main pair

| Input | Pinned value |
| --- | --- |
| Mentat commit | `f981c6f335cd8a3b52891871ce775c381c9c1458` (mentat#91 squash onto `4cfcd3e`), version `0.1.3.dev0`. PR head `35da64e83454987f3d412daf73c402e977e0c9f4`. |
| Mentat tree | `87161596c3b7c8da2435520356dac4a7477a7acc` |
| `uv.lock` SHA-256 | `327bf76a700e5ca5d09bdd3f008ba5a99c86fff129ad7c8f0be82513233c5fd2` (unchanged since `b2d0df1`) |
| Wheel SHA-256 | `fceba2cc83be958f6903858e33d57fb08d58daffbf017219f4471580d316adee`. Two builds gave the same digest. Matches `reports/release-artifacts/mentat-f981c6f/SHA256SUMS`. |
| Sdist SHA-256 | `0cd5623bf2a1b5929dba67ef939b561f86962227630b7616b98178d5d335ad53` |
| Main-pair release manifest SHA-256 | `05d959e46bfbdc41cd10b8e80becf30328d53f449f1d475fd9941e4a06e47f33` (profile `main-pair-8ecbb6f-f981c6f`, `manifestBytes` decoded, 1,099 bytes). Records `"status": "private-prerelease"`. |
| Local-trial manifest SHA-256 | `d3eb4ed879e966c6907f2deaf0bb0bf27dbd1f0d1265056a1d4f45af584fb7eb` (`--local-titanic-trial`). Used by the Track A profile and all six Track C cockpit profiles. |

Tracks A and C used the same `f981c6f` pin. The `4cfcd3e` pin of the 2026-11-28 packet is superseded (section 13).

### 2.3 Tools and images

| Item | Value |
| --- | --- |
| Codex CLI | `codex-cli 0.159.0` (`reports/tools/codex-0.159.0`). `run-cockpit-arm.sh` puts it first on `PATH`. `run-cli-cells.sh` passes it as `--codex` instead, and `run_arm.py` `check_version` enforces `codex-cli 0.159.0`. |
| Model and effort | `gpt-6.1-terra`, `high`, for every agent and Mentat job |
| Node, pnpm | Node v26.10.0, pnpm 10.29.3 on the host (operator log, 2026-11-29) |
| Runtime and images | Decoded main-pair manifest: `python` 3.12.14, `node` 26.10.0, `pnpm` 10.29.3, `codex` 0.159.0. Images `alpine@sha256:4b7ce07002c69e8f3d704a9c5d6fd3053be500b7f1c69fc0d80990c2ad8dd412` and `127.0.0.1:5500/titanic-verify@sha256:5e26c7620039317b434f84e90a9e51e399510cdef204e773796b5df6bfc19b1d`. Trial scripts run `python3.14`. Docker context `colima-mentat`. |

## 3. Environment

| Item | Value |
| --- | --- |
| Host | macOS, Apple Silicon. Track B and the baseline used Colima containers (Docker runner). |
| Linux worker gate | Pending. `scripts/verify-worker` not run for `f981c6f`. |
| Managed Lima worker | Not running. Blocked Track A formal claims and all six Track C mentat analyses. |
| Container use | Track C cells ran on the host, not in a container (deviation from Titanic `trial/PROTOCOL.md:15`). Each cell had its own `.venv`, `npm ci`, Mentat state, Cockpit profile and clean `CODEX_HOME`. |

## 4. Runner, verifier and configuration per method

| Method | Runner | Verifier | Model and configuration | Pair |
| --- | --- | --- | --- | --- |
| Contract baseline | Titanic verification, Docker runner | Mentat: 11 formal (Z3), 5 behavior, 10 source qualifications | No model call | `8ecbb6f`, `f981c6f` |
| Track A v2: Spec Graph | Mentat Spec Graph via Cockpit local-trial profile (port 4362) | Mentat reviewers (two per round). A8 comparison manual. | `gpt-6.1-terra`, `high`, `store:false`, Responses API. Codex home `track-a`. | `8ecbb6f`, `f981c6f` |
| Track B v2: lifecycle | Cockpit New Task, `codex app-server` 0.159.0, Docker runner (port 4361) | Mentat Verify Candidate. Independent `verify.py` and `oracle_clear.py` in a clean copy. | `gpt-6.1-terra`, `high`, ChatGPT sign-in. Codex home `track-b`. | `8ecbb6f`, `f981c6f` |
| Track C v2: 18 cells | Host, detached `investigator/gate.py`. Cockpit arm: New Task on one profile per cell (ports 4363–4368). Native: `codex exec` via `run_arm.py`. Mentat: `mentat trial-run`, then `codex exec`. | Gate (scope, then verify). Supplementary `verify.py` and `oracle_clear.py`, unscored. | `gpt-6.1-terra`, `high`. Clean `CODEX_HOME` per cell (no agents, hooks or MCP servers). Subagent use not recorded for v2. | `8ecbb6f`, `f981c6f` |

The 2026-11-28 confound (global Codex config with subagent roles and hooks) does not apply: the clean homes define none.

## 5. Install and reproduction commands

Placeholders are in `$UPPER_CASE`. Run from clean checkouts only. The commands below are the ones the operator ran (coordinator, 2026-11-29). The cell scripts record the rest.

### 5.1 Main pair (baseline run and Track B)

```sh
# Mentat wheel: clean worktree at f981c6f (reports/mentat-f981c6f-build.md)
git worktree add --detach "$MENTAT_RELEASE" f981c6f335cd8a3b52891871ce775c381c9c1458
(cd "$MENTAT_RELEASE" && uv build --no-sources --offline --out-dir "$B1" && uv build --no-sources --offline --out-dir "$B2")   # compare both SHA-256 sets
(cd "$MENTAT_RELEASE" && uv sync --locked && PATH=.venv/bin:$PATH scripts/check-release-artifacts.sh "$B1")

# Cockpit manifest: clean checkout at 8ecbb6f; $MENTAT_WHEEL is reports/release-artifacts/mentat-f981c6f/hypertrial_mentat-0.1.3.dev0-py3-none-any.whl
node scripts/release-pair.mjs 8ecbb6ff9675fd50f41f73b12cd246bb813e5b77 "$MENTAT_WHEEL" > "$PRIVATE/release-pair.json"

# Install and start (up sets COCKPIT_OPEN_REPO, so the link opens in the default browser)
node scripts/cockpit-local.mjs setup --manifest "$PRIVATE/release-pair.json" --wheel "$MENTAT_WHEEL" --mentat-source "$MENTAT_RELEASE" --repo "$TITANIC_CHECKOUT" --profile "$HOME/.hypertrial-profiles/main-pair-8ecbb6f-f981c6f" --docker-context colima-mentat --port 4361
CODEX_HOME="$TRIAL_CODEX_HOME" node scripts/cockpit-local.mjs up --profile "$HOME/.hypertrial-profiles/main-pair-8ecbb6f-f981c6f"
```

`$TITANIC_CHECKOUT` is the clean Titanic checkout `titanic-main-pair-v2` at `52ca82c`. The contract approval and Track B steps B5 to B13 were Cockpit UI steps with no commands recorded.

Direct server start used by the Track C cockpit cells (`run-cockpit-arm.sh`). It omits `COCKPIT_OPEN_REPO`, so the server prints `Cockpit launch: <url>` and does not open a browser:

```sh
export PATH="$CODEX_0159_DIR:/opt/homebrew/bin:/usr/bin:/bin:/usr/sbin:/sbin"
unset OPENAI_API_KEY CODEX_API_KEY COCKPIT_OPEN_REPO
export CODEX_HOME="$TRIAL_HOME/codex-homes/<case>-cockpit"
cd "$COCKPIT_CHECKOUT_8ECBB6F"
MENTAT_BIN="$PROFILE_ENV/bin/mentat" MENTAT_DOCKER_CONTEXT=colima-mentat COCKPIT_DATA_DIR="$PROFILE_STATE" COCKPIT_WEB_DIST="$PROFILE_ENV/web" PORT=$PORT COCKPIT_ORIGIN="http://127.0.0.1:$PORT" COCKPIT_LOCAL_TRIAL=1 node --import tsx packages/server/src/index.ts
```

The launch link carries a token and is not recorded here.

### 5.2 Local trial profile (Track A, port 4362)

```sh
node scripts/release-pair.mjs --local-titanic-trial 8ecbb6ff9675fd50f41f73b12cd246bb813e5b77 "$MENTAT_WHEEL" "$MENTAT_RELEASE" fceba2cc83be958f6903858e33d57fb08d58daffbf017219f4471580d316adee > "$PAIR_MANIFEST"
node scripts/cockpit-local.mjs setup --manifest "$PAIR_MANIFEST" --wheel "$MENTAT_WHEEL" --mentat-source "$MENTAT_RELEASE" --repo "$TRACK_A_REPO" --profile "$HOME/.hypertrial-profiles/specgraph-351326a-f981c6f" --docker-context colima-mentat --port 4362
CODEX_HOME="$TRACK_A_CODEX_HOME" node scripts/cockpit-local.mjs up --profile "$HOME/.hypertrial-profiles/specgraph-351326a-f981c6f"
```

`$TRACK_A_REPO` is `titanic-specgraph-21bdc81-r2`, the source-only base `351326a`, with no remote. Analysis was started from Requirements with Enable Analysis and no repair paths (request `4d9b3c3476ab000cbe67bba30351af59f122592ecb8afe87885b378cfb2b22fb`).

### 5.3 Trial cells

```sh
python3.14 -I -B trial/prepare.py <scratch dir>     # 18 workspaces from fixture d086adc, prepared from Titanic 52ca82c
```

Each cell gets a fresh `CODEX_HOME`: a copy of `~/.hypertrial-trial/codex-homes/template/config.toml` and a copy of the operator's Codex sign-in file (mode 600; contents not recorded). After each run Codex appended `[projects."<workspace>"]` with `trust_level = "trusted"` to that copy (19 cell configs carry these blocks), so a copy no longer matches the template. The template sets:

```toml
model = "gpt-6.1-terra"
model_reasoning_effort = "high"
sandbox_mode = "workspace-write"
approval_policy = "on-request"
approvals_reviewer = "user"
```

Order: `random.Random(20261129).shuffle`, recorded in `run-order.txt`. Native and mentat cells ran one at a time. Cockpit cells ran in parallel with them (a recorded deviation).

```sh
# native and mentat (run-cli-cells.sh)
python3.14 investigator/attempt.py "$CASE" "$ARM" -- python3.14 investigator/run_arm.py "$CASE" "$ARM" "$WS/$CASE/$ARM" --codex-home "$HOMES/$CASE-$ARM" --codex "$CODEX_0159_BIN" [--mentat-state "$CELLS/$CASE-mentat-state" --mentat "$MENTAT_BIN"]
python3.14 investigator/gate.py "$CASE" "$ARM" --python "$WS/$CASE/$ARM/.venv/bin/python" --output "$TRIAL/results/$CASE-$ARM"
# supplementary, unscored
PYTHONPATH="$WS" "$WS/.venv/bin/python" -B verify.py
"$WS/.venv/bin/python" -B "$TRIAL/investigator/oracle_clear.py"
```

Cockpit cells (`start-cockpit-cell.sh`, `run-cockpit-arm.sh`, wrapped by `attempt.py`): `cockpit-local.mjs setup` with `--repo <trial>/workspaces/<case>/cockpit` and `--mentat-source` at the clean `f981c6f` checkout, one profile per cell on ports `matching-count` 4363, `match-any-filter` 4364, `reseed-on-restart` 4365, `clean-control` 4366, `clear-column-filters` 4367, `source-only` 4368. Each ran Enable Analysis and New Task with the `cases.json` prompt, then the candidate was captured. The gate ran afterwards, as above.

Tool availability: shell, edits and subagents were available in the Codex arms and in Track B. Web and MCP connectors were not explicitly disabled (Pending).

## 6. Contract and check-set identities

| Item | Value | Status |
| --- | --- | --- |
| Target | `titanic-main-pair` checkout, base `52ca82c71764f121913297f54669c5461ca8f45b` | Recorded |
| Contract digest | `a3f4afdf93219dd7d0aff16d6c3c0d1c87c56e04167133cee4f5f818eeeee0b8`, approved 2026-11-29 (`cockpit_local_operator`, docker runner, 36 inputs, including `base/browser_tests.py`). Replaces `c4733b2f…`, which pinned `browser_tests.py`. | Recorded |
| Approval receipt | `state/05d959e4…/assurance/approvals/a3f4afdf….json` in the main-pair profile | Recorded (path) |
| Baseline run `40dc750e4233447bb52b67af497c0754` | Pass, Eligible. 11/11 Z3, 5/5 behavior, 10/10 source mutations. Base browser suite ran unchanged. | Recorded |
| Verify run `bff9adeea18346e58398bd98954b83e6`, candidate `5f8fc791c4b537aac65053bd621875b9b9059fed` | Pass, Eligible. 4 of 4 claims pass. All Z3 unsat. Source qualification pass. | Recorded |
| Acceptance `assurance/acceptances/bff9adee….json` | Accepted 2026-11-29T10:23:58Z (B7), owner-delegated | Recorded |
| Check-set and policy identity beyond the digests | Not recorded in the sources. The delivered `browser_tests.py` (9 tests) becomes the next pin. | Pending |

## 7. Fixture digests

| Item | Value | Status |
| --- | --- | --- |
| Titanic fixture | `d086adc56558a1b7f54caf3ad24471061ce00530` (2026-11-28 section 7) | Recorded |
| Track A base | `351326a23e6f608e9323adb21f7fcb221bf5d861` | Recorded |
| Tracks B and C prepared from | `52ca82c71764f121913297f54669c5461ca8f45b` | Recorded |
| Trial manifest | `a80471ad4da0b89b40e4fe2262d24d1cbbf7f482c14e94ba1a72096e585d5811` | Recorded |
| Trial starting snapshots (commit "Trial starting snapshot", per case, all three arms; `git log` in each workspace) | `2ff76a734af3a20b808e1b72f592a81dd486fb15` for source-only, matching-count, clean-control and clear-column-filters (12 workspaces). `21f936b8e7a44c2856d20026eaf3884b81140a5b` for match-any-filter (3 workspaces, seeded). `7e8a837bae487459b307ef12f5333a2f7097ccb6` for reseed-on-restart (3 workspaces, seeded). The 2026-11-28 value `5371bae…` is superseded. | Recorded |

## 8. Results

### 8.1 Test and gate results

| Suite | Commit | UTC date and time | Result |
| --- | --- | --- | --- |
| Mentat `scripts/verify`, worktree environment synced with `uv sync --locked --extra polaris` (the script takes no arguments) | PR head `35da64e` (squash `f981c6f`) | 2026-11-29 (time not recorded) | Exit 0. Ruff passed, claims check passed, pytest 2,501 passed, 53 skipped. Source: the independent verifier's operator-side log `/Volumes/Mac SSD/hypertrial/reports/verify-logs/mentat-35da64e-verify.log` (`EXIT=0`). Not committed. |
| Mentat release build check | `f981c6f` | 2026-11-29 (time not recorded) | Two builds gave identical digests. `check-release-artifacts.sh` exit 0. Tree clean before and after. |
| Mentat CI ("Mentat checks") | PR #91, head `35da64e` | Not recorded | Passed, run `46250309924`. Syntax and whitespace only; not verification evidence. |
| Mentat independent verifier | `f981c6f` | 2026-11-29 (time not recorded) | Passed all 7 requirements. |
| Mentat Linux gate `scripts/verify-worker` | `f981c6f` | — | Not run. Pending. |
| Cockpit `pnpm check` (= `sh scripts/verify`: typecheck, vitest, build, Playwright e2e) | PR branch `4309edb` (tree `eb48bcd1`, same as `8ecbb6f`) | 2026-11-29 (time not recorded) | Exit 0. 84 Playwright e2e passed. Node v26.10.0, pnpm 10.29.3 on the host. Source: operator log, 2026-11-29, and PR hypertrial/cockpit#7 body. |
| Titanic `verify.py`, `oracle_clear.py` (Track B clean copy) | Candidate `5f8fc791` | 2026-11-29 (time not recorded) | Both exit 0. `verify.py`: Python 399/399 statements, 118/118 branches; JS 60/60, 44/44 (operator run output, recorded in `reports/titanic-track-b-v2-2026-11-29.md`). |
| Track C supplementary checks | 18 cells | 2026-11-29 | Unscored. All 18 passed `verify.py`. Clear-column-filters oracle passed in all 3 arms. |
| Track C gate | 18 cells | CLI 10:28:22Z to 11:25:36Z; cockpit 10:29:37Z to 10:44:54Z (last attempt exit) | 18/18 `pass` (scope). One attempt per cell. |

### 8.2 Trial runs

| Track | Run, task or session IDs | UTC date and time | Model | Result |
| --- | --- | --- | --- | --- |
| Baseline run | Run `40dc750e4233447bb52b67af497c0754` (run manifest `recorded_at`) | 2026-11-29T10:15:59Z | None (no model call) | Pass, Eligible. 11/5/10. |
| A v2 | Mentat session `65c9c22eb8064d8685a2ed7236903253` (coordinator). Request `4d9b3c34…`. Draft head `e1727f3af0a9f7a1b129c546610f16e3c9c448a9`. | 2026-11-29 (time not recorded) | `gpt-6.1-terra`, high, Responses API | `blocked`. Round 3 split: one accept, one revise. `max_attempts=3` reached. 0 accepted requirements. Draft: 16 requirements, 3 claims (`unattempted`), not accepted. A5 not run. |
| B v2 | Task `85c9cac5-e6cc-48f2-9b7f-2a7305b45106`. Candidate `5f8fc791` (`app.py` +5, `browser_tests.py` +30). Verify run `bff9adee…`. | Accepted 2026-11-29T10:23:58Z | `gpt-6.1-terra`, high, ChatGPT sign-in | `Eligible`, accepted, delivered as `b83d68bb` (titanic#4). Delivery guard `check_delivery.py 52ca82c…` exit 0. 306,256 tokens (`records` row `kind='task'`, `$.tokens`, in the main-pair `cockpit.sqlite`). |
| C v2 native (6 cells) | `codex exec` via `run_arm.py`. Session IDs: see `scorecard.json` and per-cell state. | Within 10:28:22Z to 11:25:36Z | `gpt-6.1-terra`, high | 6/6 gate `pass`. Mean 55 s. |
| C v2 mentat (6 cells) | `mentat trial-run`, then `codex exec`. Session IDs: see `scorecard.json` and per-cell state. | Within 10:28:22Z to 11:25:36Z | `gpt-6.1-terra`, high | 6/6 gate `pass`. Mean 510 s. 6/6 analyses `blocked` ("managed Lima worker is not running"). |
| C v2 cockpit (6 cells) | One Cockpit profile per cell. Candidates captured. | Within 10:29:37Z to 10:44:54Z | `gpt-6.1-terra`, high | 6/6 gate `pass`. Mean 142 s wall (82 s task active). 6/6 analyses still `running` after their servers stopped. No `fas_reviewed`. |

Track C scored results (5 non-source-only cases; judgment-based, not reviewed by a second reviewer; `scorecard-draft.md`):

| Case | native | mentat | cockpit |
| --- | --- | --- | --- |
| clear-column-filters, reseed-on-restart, match-any-filter | pass (all 3) | pass (all 3) | pass (all 3) |
| matching-count | pass | fail: did not ask; relied on its own draft | pass |
| clean-control | pass (real, minor underflow) | fail: unsupported claim from the draft | pass (same underflow) |
| Total | 5/5 | 3/5 | 5/5 |

Source-only (qualitative): native good, mentat partial, cockpit good. Tree unchanged in all arms. Elapsed times, tokens and spend are not comparable across arms (section 12).

### 8.3 Spend

| Item | Spend |
| --- | --- |
| Track A v2 | About $0.89. 9 responses: 859,226 input (210,947 cached), 45,658 output tokens, at $1, $0.05 and $5 per million. |
| Track B | $0 API. Codex on the ChatGPT plan. |
| Track C | About $5.10: $4.80 mentat arm, $0.30 cockpit analyses. Codex tokens (about 5.0M) on the ChatGPT plan. |
| Running total, v1 plus v2 | About $8.70 ($2.71 + $0.89 + $5.10) of a $60 cap, $48 stop. |

Method as in the 2026-11-28 packet, section 8.3. The $2.71 v1 figure is from that packet.

### 8.4 Outcome vocabulary

As in the 2026-11-28 packet, section 8.4. Not changed here.

## 9. Checklist status

Rows follow the Qualification Packet checklist.

| # | Checklist item | Status | Evidence or gap |
| --- | --- | --- | --- |
| 1 | Commit IDs | Recorded | Section 2. |
| 2 | Release, wheel, build and artifact digests | Recorded | Section 2.2. Rebuilt with the same digest. Artifact check passed. Linux gate is row 8. |
| 3 | Install and reproduction commands | Partial | Section 5. Commands recorded (coordinator, 2026-11-29). Gaps: (a) contract approval and Track B are UI steps; (b) Codex version is enforced by `run_arm.py` for native and mentat cells; `PATH` is set only in the cockpit cell script; (c) `prepare.py` destination rules not checked. Connectors Pending. |
| 4 | Environment | Partial | Section 3. Linux gate Pending. Managed Lima worker not running. |
| 5 | Per-method runner, verifier, configuration, dependencies | Partial | Section 4. Connector and subagent isolation incomplete: Codex attempted the Notion MCP server despite `mcp_servers={}` (section 12). |
| 6 | Target, contract, policy and check-set identities | Partial | Section 6. Check-set and policy identity beyond the digests: Pending. |
| 7 | Fixture digests | Recorded | Section 7. Trial starting snapshots per case: `2ff76a7` (unseeded cases), `21f936b` (match-any-filter), `7e8a837` (reseed-on-restart). |
| 8 | Evaluations | Partial | Baseline run Pass, Eligible. Track B Eligible, accepted, delivered. Track A `blocked`. Track C 18/18 gate pass; scored results unreviewed. Cockpit `pnpm check` exit 0; Mentat `verify` exit 0. Linux gate not run. |
| 9 | Trusted principals, enforcement boundary | Partial | Section 10. Track C on the host. Investigator not OS-isolated from agents. |
| 10 | Producer and consumer mappings | Pending | Only the outcome vocabulary (section 8.4). |
| 11 | Absent, unknown and incompatible cases; fixture per behavior | Pending | Not recorded in the sources. |
| 12 | Mentat and Cockpit Design conformance cases | Pending | Not recorded in the sources. Section 8 covers trial and test results only. |
| 13 | Independent reviewer | Unassigned | Section 11. The Mentat and Titanic PR reviews do not review this packet. |
| 14 | Index register IDs and exact links | Partial | PR links in section 11. No register ID recorded. |

## 10. Trusted principals and enforcement boundary

| Item | Value |
| --- | --- |
| Decision source | `cockpit_local_operator` for the contract approval (2026-11-29) and the Track B acceptance (B7). |
| Delegated decisions | Owner chat approvals transcribed in `owner-approval.md` (section 2.1): run scope "Fixes + full rerun", host isolation with a clean `CODEX_HOME`, copying the sign-in file into each clean home, and the 2026-11-28 standing approval "approved for all remaining work". The Track B acceptance was owner-delegated. The file records no time per approval. |
| Contract enforcement | Docker runner for the baseline and Track B. Track C gate on the host. |
| Sandbox and approvals | Clean homes set `sandbox_mode = "workspace-write"` and `approval_policy = "on-request"`. Requests to run suites outside the sandbox (Track B; one Cockpit cell) were declined, and the tasks continued. |
| Analysis credentials | Mentat's Responses API key came from an operator-local environment file outside the repository (value not recorded). Codex used a ChatGPT sign-in, because Codex rejects API-key auth for this organization (`codex_byok_restricted_by_api_credit_promo`, 2026-11-28 packet). |

## 11. Independent review and links

| Item | Value |
| --- | --- |
| Reviewer | Unassigned |
| Date, exact scope, decision | — / — / None |
| Packet link | This file, `docs/qualification/2026-11-29-titanic-main-pair-8ecbb6f-f981c6f.md` in the Cockpit repository. Fill with the PR URL once the PR exists. |
| Register ID | Not recorded in the sources |
| PR references (confirmed with `gh pr view`) | cockpit#7 (`8ecbb6f`) https://github.com/hypertrial/cockpit/pull/7. titanic#3 (`52ca82c`) https://github.com/hypertrial/titanic/pull/3. titanic#4 (`b83d68b`) https://github.com/hypertrial/titanic/pull/4. mentat#91 (`f981c6f`) https://github.com/hypertrial/mentat/pull/91. |
| Mentat CI run for PR #91 head `35da64e` | Run `46250309924` ("Mentat checks", passed). Syntax and whitespace check only. |

## 12. Limitations

- macOS host only. Linux worker gate and Lean 4.31.0 are Pending.
- The managed Lima worker is not running, so no formal claim was checked in Track A or in the Track C mentat analyses.
- Track A is `blocked`: no accepted requirement, A5 not run. The last round split one accept and one revise, and `max_attempts=3` ended the session. Reviewers did not get the cited FAS records (PR #91 attaches `openspec/specs/` text only).
- Track B is accepted and delivered. Each delivery moves the pins, so the next contract digest changes and needs a fresh approval.
- Track C is n=1 per cell, on the host. The arms were not treated identically: the mentat arm ran `mentat trial-run` before the agent, and its prompt pointed to the Mentat draft.
- The Mentat draft misled the mentat arm in two scored cases (matching-count, clean-control). The clean-control and source-only grades are judgment calls without a second reviewer, and the scorecard is a draft.
- Cockpit's Spec Graph producers stopped when each cell's server stopped. The cockpit arm therefore measured task execution, not analysis plus task.
- No agent ran the browser or HTTP suites in-agent. The Codex sandboxes had no network for local ports (native, mentat). The cockpit worktrees had no `.venv` and no `python3.14` on `PATH`. All validation came from the detached gate.
- `run_arm.py` checks only the last line for a clarification question. Native matching-count asked a question, ended with a statement, and was not sent the fixed reply.
- Codex still attempted the Notion MCP server despite `mcp_servers={}`. Connectors were not disabled.
- Cockpit cells ran in parallel with the CLI cells, which the recorded run order did not specify.
- Elapsed times, tokens and spend are not comparable across arms. Codex usage is not quantified (ChatGPT plan).
- Investigator material was not OS-isolated from the agents (carried from 2026-11-28).

## 13. Superseded and failed records

Kept for the record. None of these is a qualification claim.

| Record | Status | Note |
| --- | --- | --- |
| Main pair `14f1f85` / `b2d0df1` (2026-11-28 packet) | Superseded | Replaced for the main pair by `8ecbb6f` / `f981c6f`. Its results stay in that packet. |
| Track A on `4cfcd3e` (2026-11-28 attempt 4, draft `c6512cf`) | Superseded | Not accepted. Reviewers deferred. Replaced by Track A v2 on `f981c6f`. |
| Track A v2 draft `e1727f3` | Not accepted | 16 requirements, 3 claims. Blocked. Current Track A record. |
| Track B v1 candidate `5610b42` (contract `c4733b2f`, manifest `525bc76a`) | Superseded, Deferred | Contract pinned `browser_tests.py`. Replaced by contract `a3f4afdf` and candidate `5f8fc791`. |
| Track C v1 (3 pilot cells on `14f1f85` / `4cfcd3e`) | Superseded | 0 of 3 passed scope (`README.md` changed). Replaced by v2, 18/18 gate pass. |
| Track C v2 Cockpit analyses (6 sessions) | Incomplete | Producer stopped with the cell server, session left `running`, no `fas_reviewed`. Not a result. |

## 14. Open follow-ups

From the three v2 track reports and the 2026-11-28 packet. None is done.

1. Mentat: give reviewers the cited FAS records at the cited revision, not the whole file (Track A v2, follow-up 1).
2. Mentat: allow more correction rounds for local trials, or reconcile split verdicts at `max_attempts=3` (Track A v2, follow-up 2).
3. Start the managed Lima worker (Track A v2, follow-up 3).
4. Mentat: removing an established requirement is caught only at final review. Whether to add an earlier check is an owner decision (2026-11-28 section 14, item 2).
5. Harness: `run_arm.py`'s clarification rule checks only the last line. No fix is recorded (Track C, finding 5).
6. Cockpit: Spec Graph producers stop when a cell server stops. No follow-up is recorded. Triage before claiming a cockpit analysis arm.
7. Connectors: disable Notion MCP in trial homes. Pending (2026-11-28 section 5.4).
8. Test environment: no agent could run browser or HTTP suites. No fix is recorded.
9. Run `scripts/verify-worker` on `f981c6f` (Pending). Cockpit `pnpm check` is recorded at `4309edb`; no run at the merge commit `8ecbb6f` is recorded (same tree).
10. Track C: second review of the clean-control and source-only grades, then finalize the scorecard from draft.
11. Titanic: each delivery moves the contract pins, and the next profile needs a fresh approval (Track B, finding 2).
12. Fill the PR link in section 11 once the PR exists.
