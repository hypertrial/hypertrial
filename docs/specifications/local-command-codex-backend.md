# Codex backend for the local command

Status: implemented; evidence below.
Decision: [`local-runs-may-use-codex.md`](../decisions/local-runs-may-use-codex.md).

## Probed facts (2026-12-06, Codex CLI 0.153.4, ChatGPT sign-in)

- `codex exec --json` ends a turn with
  `{"type":"turn.completed","usage":{"input_tokens":18415,"cached_input_tokens":0,"cache_write_input_tokens":0,"output_tokens":5,"reasoning_output_tokens":0}}`.
  `thread.started` and `turn.started` carry no usage.
- `--model gpt-6.1-terra` is refused for ChatGPT accounts with a `turn.failed`
  event whose message contains `model_not_in_accessible_catalog`.
- With no `--model`, the call succeeds on the account default. The event stream
  does not name the model.
- A one-word prompt used 18,415 input tokens: Codex adds its own instructions
  and skill descriptions even with `--ignore-user-config`.

## Intended behavior

- `mentat [check] --agent-backend codex`, or `MENTAT_AGENT_BACKEND=codex`,
  selects Codex. The flag wins over the environment. An unknown value is a
  usage error. `--agent-backend` before `check` is refused like the other local
  options.
- On Codex an explicit `--cost-cap` is a usage error (exit 2) before any
  snapshot. The default cap does not apply.
- Before the snapshot, once: the Codex CLI exists, `codex exec --help` and
  `codex features list` show the isolation switches, and `codex login status`
  reports a ChatGPT sign-in. Any failure prints one clear line and exits 2. No
  API key is read or required. The auth line is
  `Using Codex CLI with ChatGPT sign-in`. Each Codex call then repeats its own
  sign-in and isolation probes, as the hosted path does; a hosted failure keeps
  its original text.
- Local Codex calls pass no `--model`. The recorded model is `codex-default`.
- Usage: per succeeded call, tokens are `input_tokens + output_tokens` summed
  over its `turn.completed` events. A succeeded call with no `turn.completed`
  usage, or a malformed one, stops the run as unmetered (exit 2), as on
  Responses.
- A failed call whose error text names a plan usage limit or rate limit stops
  new calls; the report is partial with a gap naming the ChatGPT plan usage or
  rate limit; exit 3. The stop reason is the same words, "ChatGPT plan usage or
  rate limit reached". An unmetered call (exit 2) takes precedence over a plan
  limit. Codex failure text is redacted before it is shown in the terminal,
  written to the report or returned to the coordinator (keys, bearer tokens,
  JWTs and the values of JSON fields named as tokens, secrets or passwords)
  and cut to 300 characters. The private `codex-events.jsonl` still holds the
  raw event stream.
- A call cut short by stop or Ctrl-C carries `cancelled: true` and is counted as
  cancelled, not failed.
- Output: the terminal summary and `report.html` show tokens used instead of
  "Spent $X of $Y cap". `report.json` gains top-level `backend` and `model` on
  both backends; on Codex its cost block has `cap: null` and `tokens`.
- Mapping share: with no cap, only the session-time share limits mapping.

## Invariants

- Without the option, terminal output and exit codes are unchanged;
  `report.json` gains only `backend` and `model`.
- No fallback between backends.
- An unmetered call ends the run with exit 2.
- Keys are never printed; `OPENAI_API_KEY` and `CODEX_API_KEY` stay stripped
  from Codex processes.
- The audited repository is never written: Codex runs in the snapshot with
  `--sandbox read-only`, tools disabled, and command execution rejected.
- Hosted autonomy (`mentat autonomy … --agent-backend codex`) is unchanged,
  including its pinned model.
- `autonomy.py` is not changed.

## Known limitations

- Codex reads `AGENTS.md` and `.codex` files in the snapshot and may be steered
  by them. The Responses backend has no such exposure.
- A ChatGPT login status that mentions an API key anywhere is refused: the
  login check matches "api key" first, so it fails closed.
- The model is the account default and is not echoed, so it is recorded as
  `codex-default`. Results are not comparable with Responses runs.
- Plan-limit detection matches error text; other wording ends through the
  ordinary failure path (exit 2).
- A failed Codex call reports no tokens, so the total can be understated.
- Whether `reasoning_output_tokens` is included in `output_tokens` is not
  established; the total counts `input_tokens + output_tokens` only.
- Parallel Codex processes share `~/.codex`.
- Hosted autonomy on Codex pins a model that ChatGPT accounts refuse. Separate
  finding, not changed here.
- The snapshot's workspace config and the session policy name the Responses
  model on a Codex run, while `report.json` records `codex-default`.

## Tests (model-free)

Option parsing and placement; Codex with `--cost-cap` refused; preflight
refusals before any snapshot and without reading a key; token metering with the
probed usage shape; missing usage ends exit 2; cancelled counted as cancelled;
plan limit ends exit 3 with the gap; `pricing.tokens` fail-closed cases; no
`--model` in the local Codex argv and the pinned model still passed for hosted
use; `backend` and `model` in the report on both backends; existing
local-command tests unchanged apart from the two fields.

## Verification

`scripts/verify` on macOS (four workers), `scripts/verify-worker` in the Linux
worker with zero skips, independent review, and one real
`mentat check --agent-backend codex --time 300 --no-open` on a throwaway
repository.

## Evidence

Revision `adf3923` (2026-12-06). Logs:
`reports/verify-logs/2026-12-06-local-codex/adf3923/`.

- Linux gate, `scripts/verify-worker` in the `mentat-autonomy` worker on a
  `git archive` of the revision: 45 passed, 0 skipped, 184.55 s.
- macOS gate, `scripts/verify` with four xdist workers: 3,413 passed,
  53 skipped (Linux-only and Lean prerequisites), 1,713.92 s.
- Tests first: 45 of the new tests failed before the implementation; the
  tests added in each review round failed before their fixes, except four that
  pin behavior already present.
- Independent review, three rounds. Round 1 (`2a5e08d`): one blocking finding,
  hosted probe error text had changed; restored. Round 2 (`50db383`): Codex
  failure text could reach the report unredacted; fixed. Round 3 (`ad513de`):
  no blocking finding; remaining redaction gaps closed in `adf3923` as the
  reviewer specified. `adf3923` itself was not reviewed again.
- Real run on `adf3923`, Codex CLI 0.153.4, ChatGPT sign-in, no API key in the
  environment and the key file path pointed at a missing file:
  `mentat check --agent-backend codex --time 300 --no-open` on a throwaway
  repository of three files. Exit 0 in 211 s; "Using Codex CLI with ChatGPT
  sign-in"; session `blocked` with report `complete`; 5 calls, 0 failed,
  0 unmetered, 151,314 tokens; `report.json` has `backend: "codex"`,
  `model: "codex-default"`, `cap: null`; `git status` in the repository empty
  afterwards.
- Not exercised by the real run: a plan limit, a cancelled call, and whether
  calls actually overlapped (the session allows three at once; overlap was not
  measured). About 30,000 tokens per call on a 184-byte repository is Codex's
  own instruction overhead.

## Amendment: Terra at high effort only (2026-12-06)

Owner instruction: Codex runs use `gpt-6.1-terra` at high reasoning effort
only. Probed the same day on Codex CLI 0.174.0 with a ChatGPT sign-in:
`--model gpt-6.1-terra -c model_reasoning_effort="high"` succeeds with the
same usage shape; on 0.153.4 it was refused.

Changed behavior, replacing the statements above about the account default:

- Local Codex calls pass `--model gpt-6.1-terra` and high effort, exactly as
  hosted Codex calls do. The recorded model is `gpt-6.1-terra` on both
  backends.
- The option to pass no model and the `codex-default` name are removed, so no
  code path runs another model.
- A CLI that refuses the model fails each call; the run ends through the
  ordinary failure path (exit 2). There is no fallback.
- The model Codex used is still not echoed in its event stream; the record is
  the requested model.

Evidence for the amendment:

