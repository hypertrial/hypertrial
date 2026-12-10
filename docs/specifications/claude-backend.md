# Claude backend (default)

Status: implemented; live acceptance pending.
Decision: Owner, 2026-12-09. Claude becomes the default agent backend for
every Mentat job (local `mentat`/`mentat check`, Duke audits, Run Again,
cohorts, autonomy sessions, scope drafts). `codex` and `responses` stay selectable;
scope drafts always use Claude.

## Facts (claude-api skill, read 2026-12-09)

- Model `claude-haiku-5-5`: 1M context, 128K output. Adaptive thinking only,
  on by default; `output_config.effort` from `low` to `max` (default
  `medium`). There is no server-side refusal fallback; a refusal returns
  `stop_reason: "refusal"` with `stop_details.category`.
- Price per million tokens: $0.10 input / $0.50 output when the prompt is
  100K tokens or fewer; $0.50 / $2.50 above that. Thinking tokens are billed
  as output.
- Structured output: `output_config.format = {"type": "json_schema",
  "schema": ...}`; the first text block is the JSON. Assistant prefill,
  `budget_tokens` and non-default sampling parameters return 400.
- `ant auth login` stores an OAuth profile under `~/.config/anthropic/`.
  `ant auth print-credentials --access-token` prints a fresh access token
  (refreshing it if needed). `ant auth status` always exits 0; signed in means
  a `(active)` row in its Credentials block. A set `ANTHROPIC_API_KEY` or
  `ANTHROPIC_AUTH_TOKEN` outranks the profile.
- `ant` 2.18.0 for macOS arm64:
  `https://github.com/anthropics/anthropic-cli/releases/download/v2.18.0/ant_2.18.0_macos_arm64.zip`,
  sha256 `8a7edb3e4940b6a1846e2e042572d18b5201a3a1128d1dd09b989094d126988a`
  (GitHub asset digest).

## Intended behavior

### Selection
- Backends are `claude` (default), `codex` and `responses` everywhere one is
  chosen: the CLI `--agent-backend` flag and `MENTAT_AGENT_BACKEND`, the
  service (`_limits`, `_cost_cap`, preflights), the bridge, hosted autonomy
  (`autonomy_run.py`), and reports. An unknown value stays a usage error.
- `claude` takes a cost cap: default $2.00, allowed $1.00–$50. Each
  in-flight Claude call reserves its worst case (1M-token prompt plus 128,000
  output tokens, the model maximum, at the long-prompt rate, about $0.82), and that reserve is
  never clamped, so a $1.00 cap admits one call. `responses` keeps $0.50–$50
  and its reserve (clamped to a smaller cap). Below the floor: the service
  refuses with `invalid_request` ("costCap must be from 1.00 to 50 dollars"),
  the CLI exits 2 for a local `mentat check --cost-cap` on claude, and Duke's
  contracts answer 400. Duke's cap pickers offer $1, $2, $5 and $10 only.

### Credential
- The only credential is the `ant auth login` profile. No Keychain item, no
  API key.
- Per call, Mentat runs `ant auth print-credentials --access-token` (found on
  PATH, 30 s timeout) with `ANTHROPIC_API_KEY` and `ANTHROPIC_AUTH_TOKEN`
  removed from the child environment, and passes the token to the SDK client
  as `auth_token`. The client never reads either variable from the process
  environment (send only `Authorization: Bearer`). The token is never
  written to disk, logs, events or error text.
- Preflight (before the snapshot on the CLI; outside the runner guard in the
  service): `ant` exists and `ant auth status` shows an `(active)` row
  (with the same stripped environment). Otherwise exit 2 / `invalid_request`
  with "Sign in to Claude in Setup" (CLI: "Sign in to Claude: run
  `ant auth login`"). The CLI auth line is `Using Claude API with ant sign-in`.
  The status check is cached for 60 seconds (`claude_status`);
  `settings.claudeSignIn` and the end of the login child both clear the cache
  (`forget_claude_status`).

### Request (`src/mentat/autonomy_claude.py`, `ClaudeAgent`)
- Same contract as `ResponsesAgent`: `run(repo, job, output_dir, *,
  timeout_seconds) -> dict` and `cancel_all()`; `validate_job`,
  `prepare_output_dir`, `accept_answer` and 0600 private files are reused.
- Official `anthropic` Python SDK (new dependency), with `httpx2` declared
  beside it because mid-stream transport errors are raised as `httpx2` errors
  that the SDK does not wrap. The `ant` token call waits at most
  min(30 s, the remaining deadline) and is skipped once cancelled. One streamed
  `messages.stream(...)` call, final message via `get_final_message()`:
  model `claude-haiku-5-5`, `max_tokens` 128000 (`MAX_TOKENS`), `thinking={"type":
  "adaptive"}`, `output_config={"effort": <effort>, "format": {"type":
  "json_schema", "schema": AGENT_SCHEMA}}`, where `<effort>` is `high` for audits and
  checks (`local_command.run`) and `xhigh` for everything else (autonomy sessions,
  scope drafts). Owner decision 2026-12-10 (option 2 after the 3600 s probe run). One user message holding the job
  prompt, no tools, no system prompt, no `fallbacks`, no betas.
- Client: `base_url` from the module constant `_BASE_URL`
  (`https://api.anthropic.com`; tests monkeypatch it, as `claims_notion.API`
  is patched), `timeout` from the remaining deadline, SDK retries for
  429/529/5xx/connection errors (`max_retries=3`) bounded by the deadline.
  Billing and other 4xx errors are not retried.
- Accept only `stop_reason == "end_turn"` and `message.model ==
  "claude-haiku-5-5"`. `refusal` fails with the category recorded
  (`refusal: <category or none>`); `max_tokens` fails as "output limit
  reached". The answer is the first text block; over `OUTPUT_LIMIT` bytes it
  fails. A failed attempt is never a result: when the job's last attempt
  fails, `autonomy.py` records the job `succeeded` with `exhausted: true` (the
  attempt limit, for any failure), and no result is stored.
- Streamed, so the SDK's non-streaming timeout check does not apply. The
  stream's timeout is the remaining deadline, and each agent call is capped at
  `MAX_AGENT_SECONDS` (1200 s). In the failed live run each 64,000-token
  attempt finished within about 265 s of the one before, so 128K tokens stay
  near 9 minutes at that rate or faster.
- Success: `claude-events.jsonl` (one `message.completed` event: message id,
  model, effort, stop_reason, usage, request id) and `claude-result.json`;
  returns `{"status": "succeeded", ..., "backend": "claude", "model":
  "claude-haiku-5-5", "session_id": <message id>}`.
- Failure keeps the received usage. `usage_unknown` is set whenever the
  request was sent (the stream was entered on any attempt) and no usable final
  message arrived; a partial `message_start` usage is kept with it. Requests
  rejected before the stream opens (for example 400 billing errors) are not
  flagged. `cancelled: true` only for a call cut short by `cancel_all` (which
  closes the open stream). Error text is redacted (bearer tokens, JWT-like
  strings) and cut to 500 characters.
- `ANTHROPIC_CUSTOM_HEADERS` is not neutralised: the SDK merges it over the
  bearer token, so an `Authorization` line there replaces the token (the API
  rejects the call; the token is still sent only to `_BASE_URL`). Covered by
  a test; an upgrade passes `extra_headers` per request.

### Pricing (`src/mentat/pricing.py`)
- `claude_units(usage)`, in the existing unit (1/20 µ$): prompt =
  `input_tokens`; ≤ 100,000 → input × 2 + output × 10; above → input × 10 +
  output × 50. `cache_creation_input_tokens` / `cache_read_input_tokens`
  must be absent, null or 0 (Mentat sends no `cache_control`); anything else,
  or malformed usage, raises `ValueError` (fail closed, run stops unmetered).
- The cost meter in `local_command.py` prices each call by its backend.
  A call with `usage_unknown` settles at the backend's reserve ($0.82 claude,
  $0.50 responses) instead of $0 and ends the run as the unmetered stop
  ("usage unknown", exit 2). A call of that kind cut short by the meter's own
  stop (cap, time limit, interrupt) settles at the reserve as cancelled, so the
  stop's own exit code stands.
- `cost.json` (and `report.json`'s `cost`) for claude and responses carries
  `reserve_settled: {calls, dollars}`: how many calls settled at the reserve
  because their usage was unknown, and the dollars of `spent` they account for.
  Codex has no dollars, so its report has no such field.

### Status and sign-in (bridge)
- `system.status` gains `claude: {installed, signedIn, model, detail}`.
- New `settings.claudeSignIn` starts `ant auth login` detached (stripped
  environment; it opens the browser) and returns `{started: true}`; Duke
  polls `system.status`. Single-flight: while that login child runs, a
  further call returns `{started: true}` and starts no other child.

### Installer
- `scripts/install.lock.json` pins `ant` 2.18.0 as above; the installer gains
  `zip` archives (macOS `ditto -x -k`) and checks `ant --version`.

### Duke
- `AuditBackend = 'claude' | 'codex' | 'responses'`; `costCap` is valid for
  `claude` and `responses`.
- Audit, Cohort and Autonomy pickers list "Claude (Haiku 5.5)" first and
  select it by default; disabled until `claude.signedIn`.
- `costCap` for `claude` is refused below $1 (contracts: audit start, cohort
  start, autonomy run and resume); `responses` keeps $0.50.
- Setup shows a Claude row (signed in / not, detail) with **Sign In to
  Claude**.

## Open (reported, not changed by the review fixes)
- The live audit's attempt 2 was all thinking (64,000 thinking tokens of 64,000
  output). `MAX_TOKENS` is now the model maximum, but a call can still run out
  during thinking at `xhigh`. Run 2 at 128K completed its spec drafts but hit 1800 s; the 3600 s probe
  (Run 3) ended in 801 s with the spec draft rejected three times ("scoped Audit cannot map an undeclared
  source surface"). Audits now run at `high` (Owner option 2).
- Root cause of that rejection, fixed: the generate_spec prompt never stated the scoped mapping boundary, so
  the model mapped the OpenSpec notes file and `.mentat` files, and the rejection named no path. A scoped
  Audit's generator prompt now says to map only `audit_scope.components[].paths` and to leave the notes
  document, `.mentat/workspace.json` and `.mentat/fas.json` unmapped. The rejection names the offending path,
  so retry feedback is actionable. Test: `test_scoped_audit_rejects_new_mapping_outside_scope`.
- Run 4 (high effort) passed that check but hit two more rules the prompts never stated. Fixed the same way:
  - "surface references unknown requirements" now names the path and the bad ids. GENERATION_INSTRUCTIONS
    says a mapped surface lists at least one id of a requirement in the same FAS.
  - REVIEW_FINAL_SOURCE_PROMPT states the 4096-byte limit on summary plus findings, and the error gives the
    actual size. Final-source reviews get no retry feedback, so the prompt is the fix.
- Review of those fixes:
  - The unused `autonomy_final_review.validate_findings` is deleted. Its tests now cover the live
    `autonomy_source_corrections.validate_result`.
  - A surface whose path is not a string, or whose requirement_ids are not a list of strings, is a validation
    error (retried with feedback), not a crash. Unknown ids in the error are capped at 5 and 80 characters each.
  - `.mentat/fas.json` and `.mentat/workspace.json` can no longer be Audit component paths. That makes the
    old obligation-source check redundant, so it is removed.
  - The review prompt's size rule names the actual measure: ASCII-escaped JSON bytes.
- These changes alter the execution toolchain identity, because the Python modules are hashed. An autonomy
  session started on the old toolchain must be started again, and running Mentat processes report
  "restart required".
- Autonomy sessions on `claude` still record the attested policy's model
  `gpt-6.1-terra` at `high` (`autonomy_policy` schema 4 and
  `autonomy_config.validate_config`, which `check_policy` compares). The real
  model is on every job's `message.completed` event (`claude-haiku-5-5`) and
  the local report names it. Recording it in the session policy needs a
  policy schema change, so it is left for a separate change.
- A scope draft whose answer fails loses that answer's tokens: no draft is
  stored and the failed operation carries no tokens field, and Duke's
  `scopeDraftSchema` is strict, so a `cost` field cannot be added there.

## Invariants
- Tests never touch the real `~/.config/anthropic`, Keychain or network: a
  fake `ant` on PATH in a temp HOME, and a local fake Messages endpoint.
- Codex and Responses behavior is unchanged except for the default.

## Verification
- Unit: success, refusal, `max_tokens`, wrong model, malformed usage, cancel
  mid-stream, 429/529 retry then success, billing 400 no retry, environment
  keys present but not sent, token absent from every output file.
- Pricing: both tiers, the 100,000 boundary, cache tokens fail closed.
- Reserve: derived from `MAX_TOKENS`, about $0.82, under the $1.00 claude cap
  floor; unknown-usage and cut-short calls count in `reserve_settled`.
- Service/bridge/CLI: default backend is `claude`; preflight messages.
- Review fixes (targeted): cap floor in CLI, service and Duke; reserve
  unclamped for claude; usage_unknown settlement and cancel exemption;
  sent-without-message_start billed unknown; ant timeout bound; status cache
  and forget; single-flight sign-in; env header behaviour documented.
- Gates: `scripts/verify`, `scripts/verify-docker`, `pnpm smoke`, CI.
- Live (Owner signed in): one healthy Exchange audit from Duke on `claude`
  with a $2 cap; cost meter matches the API usage.
