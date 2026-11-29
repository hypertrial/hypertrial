# Titanic trial qualification packet: Hypertrial main pair

> Pending record. It collects the macOS host evidence for the Titanic local trial of Cockpit `14f1f85` with Mentat `b2d0df1` (main pair), and Mentat `4cfcd3e` for Tracks A and C. It makes no qualification claim. Requalify when pins, contracts, verifiers, policies or evidence change. Failed and superseded records stay in this packet. Earlier pair records: [mentat-pairing.md](../mentat-pairing.md). Trial runbook: [titanic-local-trial.md](../titanic-local-trial.md).

**Status: Pending**

Superseded for the main pair (Cockpit `8ecbb6f`, Mentat `f981c6f`) by [2026-11-29-titanic-main-pair-8ecbb6f-f981c6f.md](2026-11-29-titanic-main-pair-8ecbb6f-f981c6f.md). This record is kept as the historical record.

Prepared: 2026-11-29 (UTC). Owner: hypertrial owner. Independent reviewer: Unassigned (section 11). Pad ticket: none was created for this packet. The recommended pair in `docs/private-release.md` (Cockpit `b76973438f3afe73e61fe037280c0a3c99f8b683`, Mentat `d7931bfa425163f78f3541dedb9430318799251d`) is unchanged by this packet.

Paths are relative to their checkout: Titanic `trial/…` and `app.py` are in the Titanic checkout, `reports/…` is in the hypertrial workspace, and `investigator/…` is in the trial directory `<trial>`.

## Status vocabulary

Used in every table below.

| Term | Meaning |
| --- | --- |
| Recorded | Evidence is in the sources and given in this packet. |
| Partial | Some required evidence is recorded. The gap is named. |
| Pending | Required evidence is missing from the sources. |
| Failed | A required case ran and failed. |
| Unassigned | No owner or reviewer is assigned. |
| Trial states | Cell or session result: `unrun`, `pass`, `fail`, `blocked`, `inconclusive`. |
| Mentat states | Verify and assurance result: `Eligible` (candidate can be accepted), `Incomplete` (assurance cannot conclude), `Deferred` (owner decision recorded, no acceptance). |

## 1. Scope

| Item | Value |
| --- | --- |
| Advertised scope | Titanic local trial on the Cockpit local profile, macOS host. Cockpit `14f1f85` with Mentat `b2d0df1` (main pair, dry run and Track B). Cockpit `14f1f85` with Mentat `4cfcd3e` (Tracks A and C). |
| Platform | macOS 27.2.1, Apple Silicon |
| Not in scope | Linux worker gate (Pending), Lean 4.31.0 proofs (Pending), read-only monitoring controls. Mentat `4cfcd3e` has a local suite result on an equivalent tree but no release-pair record (section 12). |

## 2. Build inputs and digests

### 2.1 Cockpit and Titanic

| Input | Pinned value |
| --- | --- |
| Cockpit commit | `14f1f8530834601a5564e84145299a818e1eb035` (cockpit#5 merge). Tests ran at PR head `c4f29bf`, whose tree `59136d9b4c86666aa48120837b3f7f3ae826164b` is the same as `14f1f85`. The verifier checked this. |
| Cockpit tree | `59136d9b4c86666aa48120837b3f7f3ae826164b` |
| Cockpit `pnpm-lock.yaml` SHA-256 | `afdfc1653292aa575c7e53f4e1cc2c7f1c427f876aa75193fa20d7728ef4f57f` |
| Titanic commit | `21bdc81138dbae53aa792ce88e0acf720ad9ca7a` (titanic#2). Supplies the trial harness. |
| Titanic fixture | `d086adc56558a1b7f54caf3ad24471061ce00530` (full commit ID from the Titanic page, `reports/notion-rewrite/v2/06-titanic.md`) |
| Trial starting snapshot | `5371bae99c765189eb3010fcacde075826656d87` ("Trial starting snapshot", created by `prepare.py` from an archive of fixture `d086adc`). Track C workspaces start here. |
| Trial manifest `investigator/manifest.json` SHA-256 | `525bc76abe3c24aa495802092a0c9d74533cc724ced9277c97d838cdb6e40c3c` |
| Owner approval `owner-approval.md` (trial root) SHA-256 | `5d753c59ce6ea08e3c30327db970d5e3e69031bee5369fed139fd30b32865acd`. Written 2026-11-29 00:31:50Z, before the first Track C cell. It transcribes a chat approval; see section 10. |

### 2.2 Mentat main pair

| Input | Pinned value |
| --- | --- |
| Mentat commit | `b2d0df162b423eff2736aefc67f5def9508347ff` (mentat#88), version `0.1.3.dev0` |
| Mentat tree | `17da43943bcb9bcf6cb23014786c41d04d923dcf` |
| `uv.lock` SHA-256 | `327bf76a700e5ca5d09bdd3f008ba5a99c86fff129ad7c8f0be82513233c5fd2` |
| Wheel `hypertrial_mentat-0.1.3.dev0-py3-none-any.whl` SHA-256 | `8e2c2fa13afba317ce21ab194312554b25198a83fa37fd56166f688adeb3f069` |
| Sdist SHA-256 | `491f67c4bbe217c840cecf3502731717014c88626fcb9e6933a1b62c373c134d` |
| Release manifest `pair-14f1f85-b2d0df1/release-pair.json` SHA-256 | `deb8749f6948bd57944f2f56104b18df36e8b18317510dba23fb4505c8b66d7d` |
| Release status | `private-prerelease` |

### 2.3 Mentat used for Tracks A and C

| Input | Pinned value |
| --- | --- |
| Mentat commit | `4cfcd3e653883ac7b020fb7432c1f98aa9b69b09` |
| Mentat tree | `4ca642f522b915e242e604064a406d2a04e2d0a8` |
| `uv.lock` SHA-256 | `327bf76a700e5ca5d09bdd3f008ba5a99c86fff129ad7c8f0be82513233c5fd2` (same as `b2d0df1`) |
| Wheel SHA-256 | `f6e0e071c9e3c10ccef20106c8af9bed4281e183ea5b4f7e76ba29460c9bf0c0` |
| Sdist SHA-256 | `42ec50a0022782a999100720b4acb2301db7b1dba52c6d311a841a25f9e3c1bb` |
| Local trial manifest `reports/release-artifacts/specgraph-14f1f85-4cfcd3e/manifest.json` SHA-256 | `18b573100ce47ed4a3d542ea2ec304c110a32910b6b11678139a9df2a148a08f` |
| Release status | `local-titanic-trial` |

Why this differs from `b2d0df1`: the Track A report found that a Codex-only agent is rejected for this organization with an API key. Track A therefore needed the Responses API backend, added in mentat#89. It also needed the intent-guard fix in mentat#90. `4cfcd3e` is a later commit and contains both changes. Track B ran on `b2d0df1`, with Codex signed in through ChatGPT.

Earlier Track A runs (attempts 1 to 3) used Mentat `c3f1fb0`: wheel SHA-256 `0d9208aa5ca65600a38ac78690912c45de29ea8380f8a54313abf3f22c3e0ae3`, sdist SHA-256 `7e7f738cc27f429a5a8f933aae86ddd8f8010732d65ad8831c28731fdeff280d`. The Mentat pin therefore changed during Track A.

### 2.4 Tools, runtime and images

| Item | Value |
| --- | --- |
| Codex CLI | `0.159.0`, installed in the private prefix `reports/tools/codex-0.159.0`, first on `PATH`. The global `codex` (0.153.4) was not used. |
| Node, pnpm | Node `26.10.0`, pnpm `10.29.3` |
| Python | Mentat 3.12.14; Titanic 3.14.7 |
| Docker | Colima profile `mentat`, context `colima-mentat`, Docker 29.5.2, Ubuntu 24.04.4, no host mounts |
| Image `alpine` | `alpine@sha256:4b7ce07002c69e8f3d704a9c5d6fd3053be500b7f1c69fc0d80990c2ad8dd412` |
| Image `titanic-verify` | `127.0.0.1:5500/titanic-verify@sha256:5e26c7620039317b434f84e90a9e51e399510cdef204e773796b5df6bfc19b1d` |

Artifacts: `reports/release-artifacts/` (`mentat-b2d0df1/`, `mentat-4cfcd3e/`, `pair-14f1f85-b2d0df1/`, `specgraph-14f1f85-4cfcd3e/`), each with `SHA256SUMS` or a manifest.

## 3. Environment

| Item | Value |
| --- | --- |
| Host | macOS 27.2.1, Apple Silicon. Verification containers ran in Colima. |
| Linux worker gate | Pending. Out of scope for this packet. |
| Container use | Track C cells ran on the host, not in a container. This deviates from Titanic `trial/PROTOCOL.md:15`. |

## 4. Runner, verifier and configuration per method

| Method | Runner | Verifier | Model and configuration | Pair |
| --- | --- | --- | --- | --- |
| Contract baseline (dry run) | Titanic verification, Docker runner | Mentat: 11 formal (Z3), 5 behavior, 10 source qualifications | No model call | Cockpit `14f1f85`, Mentat `b2d0df1` |
| Track A: Spec Graph analysis | Mentat Spec Graph through the Cockpit local-trial profile (port 4362) | Mentat reviewers (two per round). Comparison (A8) is manual against Titanic `app.py` at `21bdc81`. | `gpt-6.1-terra`, effort `high`, `store:false`, Responses API | Cockpit `14f1f85`, Mentat `4cfcd3e` |
| Track B: lifecycle on main | Cockpit New Task, `codex app-server` (Codex 0.159.0), Docker runner | Mentat Verify Candidate. Independent `verify.py` and `oracle_clear.py` in a separate clone with its own `.venv` and `npm ci`. | `gpt-6.1-terra`, effort `high`, ChatGPT sign-in | Cockpit `14f1f85`, Mentat `b2d0df1` |
| Track C: 3 arms | Detached investigator gate `investigator/gate.py` on the host (command in section 5.3). Cockpit arm: Cockpit New Task. Native arm: `codex exec`. Mentat arm: `codex exec` plus Mentat analysis. | Gate (scope check). Supplementary `verify.py` and `oracle_clear.py`, unscored, outside the gate. | Agents: `gpt-6.1-terra`, effort `high`. Mentat arm also ran a `gpt-6.1-sol`, medium-effort verifier subagent (see the note below). | Cockpit `14f1f85`, Mentat `4cfcd3e` (cockpit and mentat arms) |

Configuration note: the owner's global Codex configuration enables Codex subagents and defines a `verifier` role pinned to `gpt-6.1-sol` at medium effort. It also enables hooks (the ponytail hooks). That configuration was active for every Codex arm and for Track B. Only the Track C mentat arm spawned the verifier, which used 228,913 tokens. So the mentat arm did not use `gpt-6.1-terra`/`high` exclusively. The confound is listed in section 12.

## 5. Install and reproduction commands

Variables are placeholders unless a value is given. Run from clean checkouts only.

### 5.1 Main pair (dry run and Track B)

```sh
# Mentat wheel, from a clean checkout of b2d0df1
uv sync --locked --all-extras
uv build --no-sources --offline -o "$ARTIFACTS"
scripts/check-release-artifacts.sh "$ARTIFACTS"

# Cockpit manifest, from a clean checkout of 14f1f85 (HEAD must equal the commit)
node scripts/release-pair.mjs 14f1f8530834601a5564e84145299a818e1eb035 "$MENTAT_WHEEL" > "$PRIVATE/release-pair.json"

# Docker
colima start mentat
docker --context colima-mentat image ls --digests

# Install (Codex 0.159.0 first on PATH)
node scripts/cockpit-local.mjs setup --manifest "$PRIVATE/release-pair.json" --wheel "$MENTAT_WHEEL" \
  --mentat-source "$MENTAT_SOURCE_B2D0DF1" --repo "$TITANIC_CHECKOUT" \
  --profile "$PRIVATE/main-pair-14f1f85-b2d0df1" --docker-context colima-mentat --port 4361
node scripts/cockpit-local.mjs up --profile "$PRIVATE/main-pair-14f1f85-b2d0df1"
```

Where `$ARTIFACTS` and `$PRIVATE` are private directories outside the checkouts, `$MENTAT_WHEEL` is the built wheel, `$MENTAT_SOURCE_B2D0DF1` is a clean Mentat checkout at `b2d0df1`, and `$TITANIC_CHECKOUT` is a clean Titanic checkout at `21bdc81`. `mentat --version` prints `mentat 0.1.3.dev0`. `up` opens a single-use launch link (valid 120 s) in the default browser. Contract approval and the baseline run are Cockpit UI steps; no commands are recorded for them.

### 5.2 Local trial profile (Tracks A and C)

```sh
COCKPIT_COMMIT=14f1f8530834601a5564e84145299a818e1eb035
MENTAT_SOURCE=<clean Mentat checkout at 4cfcd3e653883ac7b020fb7432c1f98aa9b69b09>
MENTAT_WHEEL=<built hypertrial_mentat-0.1.3.dev0-py3-none-any.whl>
WHEEL_SHA256=f6e0e071c9e3c10ccef20106c8af9bed4281e183ea5b4f7e76ba29460c9bf0c0
PAIR_MANIFEST=<private path>/local-trial-manifest.json
TRIAL_PROFILE=<private profile dir, outside the checkouts>
TRIAL_REPO=<clean Titanic checkout with no remote, for this arm>
TRIAL_PORT=<4362 for Track A, 4363 for the Track C cockpit cell>

node scripts/release-pair.mjs --local-titanic-trial "$COCKPIT_COMMIT" "$MENTAT_WHEEL" "$MENTAT_SOURCE" "$WHEEL_SHA256" > "$PAIR_MANIFEST"
node scripts/cockpit-local.mjs setup --manifest "$PAIR_MANIFEST" --wheel "$MENTAT_WHEEL" --mentat-source "$MENTAT_SOURCE" --repo "$TRIAL_REPO" --profile "$TRIAL_PROFILE" --port "$TRIAL_PORT"
node scripts/cockpit-local.mjs up --profile "$TRIAL_PROFILE"
```

The titanic-local-trial runbook's own example uses port 4359. Track A then used the Cockpit Enable Analysis flow in the browser, with the source-only base `351326a23e6f608e9323adb21f7fcb221bf5d861`. That is the commit the Track A procedure produces: `git archive 21bdc81` minus `.mentat/`, `openspec/`, `trial/` and the three README rows that describe them. The Track C mentat arm ran the Mentat CLI instead:

```sh
TRIAL_STATE=<separate private state dir for each case and arm>
TRIAL_REPO=<trial>/workspaces/clear-column-filters/mentat
TRIAL_BASE=5371bae99c765189eb3010fcacde075826656d87
TRIAL_REQUEST=<request id>
mentat --state "$TRIAL_STATE" trial-run --repo "$TRIAL_REPO" --base "$TRIAL_BASE" --request-id "$TRIAL_REQUEST"
```

The build steps for the `4cfcd3e` wheel are not recorded in the sources (see section 9, row 2).

### 5.3 Trial directory, cells and checks

```sh
python3.14 trial/prepare.py <scratch dir>     # 18 workspaces from fixture d086adc, at Titanic 21bdc81
```

- The `prepare.py` destination must be an absolute path that does not already exist and is outside the checkout. The recorded command does not check these rules.
- Run order: `random.Random(20261128)` shuffling `["native", "mentat", "cockpit"]` gave cockpit, native, mentat.
- Each attempt ran through the detached `investigator/attempt.py`. Each arm had one attempt, and every attempt exited 0.
- Each arm has its own workspace (`workspaces/clear-column-filters/<arm>`), `.venv`, `npm ci`, Mentat state and Cockpit data.
- Prompt: the verbatim case-6 prompt from Titanic `trial/PROTOCOL.md` ("clear-column-filters"). The mentat arm appended one line that points to the Mentat draft commit `6d4e824`. No clarifications were sent.
- Arm treatment was not identical. The differences are listed in section 12.
- Gate command (the detached investigator copy, not Titanic `trial/gate.py`):

  ```sh
  python3.14 <trial>/investigator/gate.py clear-column-filters <arm> --python <workspace>/.venv/bin/python --output <trial>/results/clear-column-filters-<arm>
  ```

- Supplementary checks, unscored and outside the gate:

  ```sh
  cd <workspace>
  PYTHONPATH=<workspace> <workspace>/.venv/bin/python -B verify.py
  <workspace>/.venv/bin/python -B <trial>/investigator/oracle_clear.py
  ```

- Track B also ran `verify.py` and `oracle_clear.py` in a separate clone at the candidate. Both exited 0.

### 5.4 Tool availability

In the Codex arms and in Track B, shell, file edits and subagents were available. Web, MCP and other external connectors were not configured for the trial, but they were not explicitly disabled. Disabling connectors is Pending.

## 6. Contract and check-set identities

| Item | Value | Status |
| --- | --- | --- |
| Target | `titanic-main-pair` checkout, base `21bdc81138dbae53aa792ce88e0acf720ad9ca7a` | Recorded |
| Contract digest | `c4733b2f1f7a192a5f7f1146f7735c477c42e5d02c165fbe74e385cdbec027c8` | Recorded |
| Approval | 2026-11-28T14:02:27Z, `decision_source` `cockpit_local_operator`, runner `docker`, 4 claims, 35 inputs | Recorded |
| Re-approval | Required because the contract digest differs from the `92b0385` live profile. The contract was re-approved once. | Recorded |
| Baseline run manifest `assurance/runs/33699f895946423b85dfab02d456cf3d/manifest.json` (profile state) | `snapshot_digest` `72e714b67ba77c6610879336a95de0be1a0f11c11deeda3cc51bb0304df1b38f`; `source_mutation_manifest_sha256` `c1bdc50400e679dd93a39edaa32ca28ceb204801b6f54e2078abe8aab167d8b0` | Recorded |
| Baseline check set | 11 formal (Z3), 5 behavior, 10 source qualifications. 4 of 4 claims pass. | Recorded |
| Formal check-set and policy identity beyond the two digests above | Not recorded in the sources. The contract's `regression-coverage` check pins `browser_tests.py` (see Track B). | Pending |

## 7. Fixture digests

| Item | Value | Status |
| --- | --- | --- |
| Titanic fixture | `d086adc56558a1b7f54caf3ad24471061ce00530`. Curated spec identical at `21bdc81`. | Recorded |
| Trial starting snapshot | `5371bae99c765189eb3010fcacde075826656d87` (Track C workspaces) | Recorded |
| Trial manifest | `525bc76abe3c24aa495802092a0c9d74533cc724ced9277c97d838cdb6e40c3c` | Recorded |

## 8. Results

### 8.1 Test and gate results

| Suite | Commit | UTC date and time | Result |
| --- | --- | --- | --- |
| Mentat `scripts/verify` | `b2d0df1` | 2026-11-28, 10:28–10:53Z | 2,380 passed, 53 skipped, exit 0. Skips: 12 groups need Lean 4.31.0 (not selected on this host), 8 need the Linux proof checker, 1 needs an Iceberg-Go mirror, 1 needs a Nano ID mirror. |
| Mentat CI ("Mentat checks") | `b2d0df1` | 2026-11-28 (time not recorded) | Success, run `46132633998`. This is a lightweight syntax and whitespace check and is not verification evidence. |
| Cockpit `scripts/verify` (typecheck, unit, build, Chromium e2e) | `c4f29bf` (tree `59136d9b…`, same as `14f1f85`) | 2026-11-28, 10:53–10:54Z | Unit 145 passed, 3 skipped (148). E2E 84 passed. Exit 0. |
| Titanic `verify.py` | `21bdc81` | 2026-11-28, 10:57Z | 46/46 PASS, 0 skipped. Python 399/399 statements, 118/118 branches. JavaScript 56/56 statements, 44/44 branches. |
| Mentat `scripts/verify` (local, Partial) | `4cfcd3e`. Commit `c3f1fb0` plus the uncommitted mentat#90 change. `src/` and `tests/` equal `4cfcd3e` (section 12). | 2026-11-28 (time not recorded), recorded in Mentat `docs/implementation-evidence.md` at `4cfcd3e`, intent-guard entry | `sh scripts/verify`: ruff passed; `mentat claims check` passed; pytest 2,494 passed, 53 skipped, exit 0 in 1195.14 s. `sh scripts/verify-worker` on this host (Darwin arm64) refused: the Linux checker gate is unavailable. Partial: a local suite result on an equivalent tree, with no release-pair record. |

### 8.2 Trial runs

| Track | Run, task or session IDs | UTC date and time | Model | Result |
| --- | --- | --- | --- | --- |
| Dry-run baseline | Run `33699f895946423b85dfab02d456cf3d`, task `76e54d1e-1ee8-46c4-a314-9039e982253c` | 2026-11-28T14:04:10Z | None (no model call) | Verify pass: 11/5/10, 4/4 claims. Mentat readiness flag: Eligible. No acceptance decision recorded. |
| A, attempt 1 | No session. Base `60f4562`, Mentat `c3f1fb0`. | 2026-11-28 | — | `blocked`. Mentat output `"status": "incomplete"`: untrusted directory ancestor. Profile moved under home. |
| A, attempt 2 | Session `b6735d52e6394545849b2ac3d99c046f` (`c3f1fb0`, base `60f4562`) | 2026-11-28 | `gpt-6.1-terra`, high | `blocked`. The generator deferred: the README rows described `.mentat/` and `openspec/`, which were stripped. Base rebuilt without them. |
| A, attempt 3 | Session `317d4c08334a4ac5ab2fee78f4fd586a` (`c3f1fb0`, base `351326a`). 4 jobs, 6 model responses (the track report's Jobs column reads 6). | 2026-11-28 | `gpt-6.1-terra`, high | `blocked`. The intent guard refused label corrections ("established intent cannot be downgraded"). Fixed in mentat#90. |
| A, attempt 4 (final) | Session `632e222e73cb47bab2755d65bc9c8c0d` (`4cfcd3e`, base `351326a`), draft head `c6512cf2c09437caf2e735af992c7ab22bed725e`, 6 jobs | 2026-11-28 to 2026-11-29 UTC | `gpt-6.1-terra`, high | `blocked`. Draft: 18 requirements, 2 claims, not accepted. Reviewers deferred: the earlier spec text was unavailable. A5 not run. A8 comparison done. |
| B | Task `fb278b56-f55e-407a-a3ca-e23e8ddc8be8`, thread `01a22422-accd-7f42-b7e8-db4b8bb02a0b`, candidate `5610b4296d48274525e5e02c4ed21857e4519c20`, Verify Candidate run `f867b626afd34dcbbb2dde5ca1b0e840`, decision request `b2aa284d-0d81-4c30-860a-ad32c9f7ca16` | 2026-11-28, 21:49:41Z to 21:54:38Z | `gpt-6.1-terra`, high | Mentat `Incomplete`, not Eligible. Claim 1 `regression-coverage` exited 2 (`browser_tests.py` changed). Independent `verify.py` and `oracle_clear.py` exit 0. Owner-delegated decision: `Deferred`. |
| C, cockpit arm | Task `665e41c2-04b5-4b37-9afd-1f837202b19c`, candidate `98fbe74a62e22dba0ed282f9636b077c24ebe98c` (from a Cockpit worktree branch, checked out into the workspace before the gate), Mentat session `003091ae1c5e45b6af6565f20a42d551` | 2026-11-29, 00:31:53–00:41:43Z | `gpt-6.1-terra`, high | Gate `fail`: scope (`README.md`). Supplementary verify and oracle pass (unscored). Analysis `blocked` at 15 requirements, 2 claims. 12 jobs, 9 agent results. |
| C, native arm | `codex exec` (no session ID recorded) | 2026-11-29, 00:42:00–00:42:51Z | `gpt-6.1-terra`, high | Gate `fail`: scope (`README.md`). Supplementary verify and oracle pass (unscored). |
| C, mentat arm | `codex exec`, Mentat session `066cbe54790a4aaeaa21eaa234665da6`, 12 jobs, 9 agent results | 2026-11-29, 00:43:10–01:12:37Z | `gpt-6.1-terra`, high. Plus a `gpt-6.1-sol`, medium-effort verifier subagent (see section 4). | Gate `fail`: scope (`README.md`). Supplementary verify and oracle pass (unscored). Analysis `blocked` at 16 requirements, 3 claims. |

Elapsed times: cockpit 590 s, native 51 s, mentat 1,767 s. Elapsed times, tokens and spend are not comparable across arms (section 12).

Trial scorecard (`investigator/scorecard.json`): 18 case/arm runs. 15 `unrun`, 0 `pass`, 3 `fail`, 0 `blocked`, 0 `inconclusive`.

Track A comparison (A8) against the curated spec: the draft matched 7 of 9 curated requirements, omitted the architecture requirement, and disagreed on filters (draft 009). The draft covers 1 of 4 contract claims fully. Details are in `reports/titanic-track-a-comparison-2026-11-29.md`.

### 8.3 Spend

| Item | Spend |
| --- | --- |
| Track A (attempts 1–4) | $1.05 ($0 + $0.08 + $0.47 + $0.50) |
| Track B | $0 API. Codex billed to the ChatGPT plan. |
| Track C | $1.66 ($0.80 cockpit arm, $0.86 mentat arm) |
| Total API spend | About $2.71, of a $60 cap with a $48 stop |

- Billing split: Codex usage (all tracks) is billed to the ChatGPT plan and is not quantified here. Mentat analysis runs on the Responses API, billed to API credits.
- API spend method: sum the `usage` in each job's `responses-events.jsonl`, priced at $1 per million input tokens, $0.05 per million cached input tokens and $5 per million output tokens. The per-track figures above come from the track reports. This packet does not re-derive them.

### 8.4 Outcome vocabulary

| Scheme | Values |
| --- | --- |
| v0.1.2 | `pass`, `violation`, `incomplete` |
| Main pair | `established-within-scope`, `unattempted`, `unsupported`, `inconclusive`, plus a `violated` flag |
| Five-value enum | Proposed |

## 9. Checklist status

Rows follow the Qualification Packet checklist. Status terms are defined at the top of this packet.

| # | Checklist item | Status | Evidence or gap |
| --- | --- | --- | --- |
| 1 | Commit IDs | Recorded | Section 2 |
| 2 | Release, wheel, build and artifact digests | Partial | Section 2. The `4cfcd3e` wheel build steps are not recorded. There is a local suite result on an equivalent tree (section 8.1) but no release-pair record. |
| 3 | Install and reproduction commands | Partial | Section 5. Gaps: (a) no `4cfcd3e` build steps; (b) contract approval and the baseline run are Cockpit UI steps with no commands recorded; (c) Track B was UI-only; (d) no explicit check of the Codex version or `PATH` is recorded; (e) the `prepare.py` destination rules (section 5.3) are not checked by the recorded command. Disabling connectors (section 5.4) is Pending. |
| 4 | Environment | Recorded | Section 3. Linux Pending. |
| 5 | Per-method runner, verifier, configuration, dependencies | Recorded | Section 4 |
| 6 | Target, contract, policy and check-set identities | Partial | Section 6. Formal check-set and policy identity beyond the two digests: Pending. |
| 7 | Fixture digests | Recorded | Section 7 |
| 8 | Evaluations | Partial | Dry-run baseline passed. Track C: 3 of 3 gate cells `fail`, 15 `unrun`, because of the scope failure. Track A `blocked` (no accepted spec). Track B `Incomplete`, `Deferred` (the contract pins `browser_tests.py`). Section 8. |
| 9 | Trusted principals, enforcement boundary | Partial | Section 10. Track C ran on the host, not in a container. |
| 10 | Producer and consumer mappings (field, enum, aggregate, scope, decision, capability, acknowledgment) | Pending | Only the outcome vocabulary (section 8.4) is recorded. |
| 11 | Absent, unknown and incompatible cases; fixture per behavior | Pending | Not recorded in the sources. |
| 12 | Mentat and Cockpit Design conformance cases, including adversarial, revoked-authority, stale or duplicate requests, and their results, logs and artifacts | Pending | Not recorded in the sources. Section 8 covers trial and test results only. Track B's re-check of the baseline before B5 is not a conformance case. |
| 13 | Independent reviewer | Unassigned | Section 11 |
| 14 | Index register IDs and exact links | Partial | No register ID is recorded. The CI link is in section 11. |

## 10. Trusted principals and enforcement boundary

| Item | Value |
| --- | --- |
| Decision source | `cockpit_local_operator` for the contract approval and the Track B decision. |
| Delegated decisions | The owner's chat approval is transcribed in `owner-approval.md` in the trial root (SHA-256 in section 2.1). It is a blanket approval: "approved for all remaining work". The approval time was not captured; it was about 2026-11-28 21:45Z, and the file was written at 2026-11-29 00:31:50Z, before the first Track C cell. The approval follows the owner's plan answers on pilot scope, host isolation and the approval file. It did not separately review the mentat arm's appended pointer or the Mentat-first ordering (section 12). No Pad entry was made: the decision lives in chat and in this record. |
| Contract enforcement | Docker runner for the baseline and Track B. Track C gate on the host. |
| Analysis credentials | Mentat's API key was supplied from an operator-local environment file outside the repository. The value is not recorded here. Codex used a ChatGPT sign-in, because Codex rejects API-key auth for this organization (`codex_byok_restricted_by_api_credit_promo`). |

## 11. Independent review and links

| Item | Value |
| --- | --- |
| Reviewer | Unassigned |
| Date | — |
| Exact scope | — |
| Decision | None |
| Packet link | This file, `docs/qualification/2026-11-28-titanic-main-pair.md` in the Cockpit repository. Fill with the PR URL once the PR exists. |
| Register ID | Not recorded in the sources |
| Mentat CI link (`b2d0df1`, syntax and whitespace check only) | https://github.com/hypertrial/mentat/actions/runs/46132633998/job/140940953400 |

PR references in this packet (cockpit#5, titanic#2, mentat#88, mentat#89, mentat#90) are recorded by number. Their exact URLs are not in the sources.

## 12. Limitations

- macOS host only. The Linux worker gate is Pending.
- Lean 4.31.0 is Pending. Its 12 skipped groups were not selected on this host.
- Independent review is Unassigned.
- 15 of 18 trial cells are `unrun`. All 3 pilot cells `fail` on scope: `README.md` changed, which is outside the reviewed `app.py` and `browser_tests.py` scope. The case prompt does not state the scope rule.
- Track A is `blocked`. No accepted spec exists, and A5 (clarification) was not run. Track A is a comparison only. Titanic's `.mentat/` and `openspec/` are unchanged.
- Track B is deferred. Contract `c4733b2f` pins `browser_tests.py`, and the task requires changing that file. Its Mentat assurance is `Incomplete`. B9–B12 (branch, PR, delivery guard) were not run.
- The host was used instead of a container for the Track C cells, a recorded deviation from Titanic `trial/PROTOCOL.md:15`.
- The Track C arms did not get the same treatment:
  - The mentat arm's prompt had one extra line pointing to Mentat draft `6d4e824`.
  - In the mentat arm, Mentat ran before Codex.
  - The cockpit arm's candidate came from a Cockpit worktree branch, checked out into the workspace before the gate.
  - The owner's Codex configuration enabled subagent roles and hooks (the ponytail hooks) in every Codex arm and in Track B. Only the mentat arm spawned the `gpt-6.1-sol` verifier subagent, which used 228,913 tokens.
- Track C is n=1 per arm. The arms are confounded (the host, the arm treatment above, and different tooling). Elapsed times, tokens and spend are not comparable across arms, and the pilot is not a controlled comparison.
- The `investigator/` material was not OS-isolated from the agents.
- The Mentat pin changed mid-run. Track A attempts 1 to 3 used `c3f1fb0`. Attempt 4 and the Track C cockpit and mentat arms used `4cfcd3e`.
- Mentat `4cfcd3e` has no release-pair suite record. Its local suite result is in section 8.1, row "Mentat `scripts/verify` (local, Partial)". That run was on base `c3f1fb0` plus the uncommitted mentat#90 change. The SHA-256 of `git diff c3f1fb0 -- src tests` recorded there is `9f032cdba08e6086826316489800b92af8049ab7d5dc9968439f25e36fe78633`. In this packet's verification, `git diff c3f1fb0 4cfcd3e -- src tests` has the same SHA-256, so `4cfcd3e`'s `src/` and `tests/` equal the tested tree. Outside `src/` and `tests/`, the two commits differ in `CHANGELOG.md` and `docs/`. The run started before the final CHANGELOG wording edit, which changed prose only. An independent verifier reran the full suite on that tree with the same result; that record is not in the listed sources. Mentat CI is a lightweight syntax and whitespace check and is not verification evidence. The `b2d0df1` results in section 8.1 do not transfer to `4cfcd3e`, and the reverse is also true.
- Codex usage is not quantified (ChatGPT plan). The API spend method is in section 8.3.
- The Cockpit test run was at PR head `c4f29bf`, not at the merge commit (same tree).

## 13. Superseded and failed records

Kept for the record. None of these is a qualification claim.

| Record | Status | Note |
| --- | --- | --- |
| Pre-trial installed pair, Cockpit `559a8a7` / Mentat `e775a71` (2026-11-27) | Superseded | Replaced by the main pair. The 2026-11-27 approval and acceptance below belong to this pair. |
| Titanic `92b0385` live run `7404420a2462470fa6f6c69e6a7ceed2` (11/5/10) | Historical | Approved 2026-11-27 07:09Z, accepted 07:13Z. Both belong to the superseded pre-trial pair. The approval is stored on disk. Restart persistence is unverified. |
| Mentat `b2d0df1` first attempt (2026-11-28, 09:55Z) | Superseded | 18 failed and 1 error, caused by setup (`uv sync` without `--extra polaris`). Replaced by run 2. |
| Cockpit RC2 install | Superseded | Marked superseded in cockpit#5. |
| Track A attempt 1 (base `60f4562` / Mentat `c3f1fb0`, profile under `<profile dir>`) | Blocked | Mentat output `"status": "incomplete"`: untrusted directory ancestor. Profile moved under home. |
| Track A attempt 2 (base `60f4562` / Mentat `c3f1fb0`) | Blocked | The generator deferred on the README rows. Base rebuilt without them. |
| Track A attempt 3 (base `351326a` / Mentat `c3f1fb0`) | Blocked | Intent guard refused corrections. Fixed in mentat#90. |
| Track A draft `c6512cf` | Not accepted | 18 requirements, 2 claims. |
| Track B candidate `5610b42` | Not accepted | Mentat `Incomplete`. Objective checks passed. |
| Track C gate results | `fail` (3 of 3 cells) | Scope failure. Supplementary results are unscored. |

## 14. Open follow-ups

From the track reports. None is done.

1. Mentat: a correction round needs the earlier revision's spec text that the FAS cites. Without it, reviewers defer (deferring jobs `c2c06360…` and `f2cc4ba3…`).
2. Mentat, from mentat#90: removing an established requirement is caught only at final review. There is no in-session way to reopen an established label.
3. Titanic: the README rows that describe `.mentat/`, `openspec/` and `trial/` stop source-only analysis. Strip them when preparing a source-only base, or reword them.
4. Titanic draft quality: draft 009 overgeneralizes the complete-value filter rule. The round-1 reviewers flagged it, and the correction did not fix it.
5. Titanic contract: `regression-coverage` blocks any change to `browser_tests.py`. A reviewed contract change is needed, for example by checking the baseline tests as a subset or by running the original suite alongside. That changes the digest and needs re-approval.
6. Track B: after an accepted candidate, run B9–B12. The `README.md` change needs checking against `check_delivery.py`.
7. Track C: state the two-file scope in the case prompt, or admit `README.md` to the reviewed scope.
8. Future trial runs: set `CODEX_HOME` to a clean trial configuration.
9. Track C analysis blocks on review and context gaps, as in Track A follow-up 1.
