# Agent entry point

Use Git for code changes and the repository's verification scripts for validation.

Read [`PROJECT_AGENT.md`](PROJECT_AGENT.md) before implementation. It holds repository-specific invariants, stack notes, and the native verification commands wrapped by `scripts/verify-fast` and `scripts/verify`.

## Working agreements

Implement the smallest coherent change. Do not silently expand scope. Keep unrelated work separate.

## Verification

Development feedback: `scripts/verify-fast`

Completion gate: `scripts/verify`

Completion requires the applicable verification to pass. Record why if a required command cannot run.

## Evidence and handoffs

Incomplete work must include a handoff a fresh agent can resume without chat history.

Consequential work needs independent adversarial review before completion.
