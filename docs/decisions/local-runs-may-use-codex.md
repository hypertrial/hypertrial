# Local runs may use the Codex backend

Date: 2026-12-06. Owner decision. Reverses "Local runs use the Responses
backend only" (CHANGELOG, "Add the local `mentat` command").

## Decision

Bare `mentat` and `mentat check` accept `--agent-backend codex` (or
`MENTAT_AGENT_BACKEND=codex`) and then run on the Codex CLI under a ChatGPT
sign-in. The default stays the Responses backend with an API key. There is no
fallback in either direction.

| Topic | Decision |
|---|---|
| Dollar cap | None on Codex; a plan is not billed per token. Only `--time` bounds the run. |
| `--cost-cap` with Codex | Usage error, exit 2, before any snapshot. |
| Usage | Total tokens are reported and recorded. A succeeded call with no usage stops the run, exit 2. |
| Model | `gpt-6.1-terra` at high reasoning effort only, the same pinned model as Responses and hosted Codex (owner, 2026-12-06, replacing the account default chosen earlier that day). Codex CLI 0.153.4 refused this model for ChatGPT accounts (`model_not_in_accessible_catalog`); 0.174.0 accepts it. An older CLI therefore fails each call; there is no fallback to another model. |
| Recording | `report.json` gains `backend` and `model`; schema version stays 1. |
| Repository instruction files | Codex reads `AGENTS.md` and `.codex` in the snapshot. Documented, not blocked. |
| Parallel calls | Three, as on Responses. |
| Plan limit | Stops new calls; the report is partial with a gap naming the plan limit; exit 3. |
| Up-front check | Once, before the snapshot: CLI present, isolation switches present, ChatGPT sign-in. No version comparison. |

## Why

The owner wants to run local audits on a ChatGPT plan without an API key.
Standalone exit-test runs stay on Responses so results remain comparable.
