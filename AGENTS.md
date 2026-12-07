# Agent entry point

Git is the source of truth for code, specifications, decisions, and handoffs. Run substantial verification locally; GitHub CI is a lightweight syntax and whitespace check. Record the exact commands, revision, outcomes, and unavailable prerequisites in the implementation evidence.

Read [`PROJECT_AGENT.md`](PROJECT_AGENT.md) before implementation. It holds repository-specific invariants, stack notes, and the native verification commands wrapped by `scripts/verify-fast` and `scripts/verify`.

## Work

Before substantial implementation, record intended behavior, invariants, regression surfaces, and verification in a versioned repository specification. Keep scope and decisions readable without access to another service.

## Lifecycle

specify → test/reproduce → implement → targeted verification → full verification → adversarial review → fix findings → re-verify → CI → evidence → done

Implement the smallest coherent change. Do not silently expand scope. Record unrelated findings separately.

## Verification

Development feedback: `scripts/verify-fast`

Completion gate: `scripts/verify`

Both gates include Duke, which lives in `duke/` with its own `AGENTS.md`. Work inside `duke/` follows that file; the root gates only run its checks.

Checker gate: `scripts/verify-worker` is required only for changes to the five checker inputs
(`src/mentat/proof_checker.py`, `src/mentat/proof_lean.py`, `src/mentat/canonical.py`, `tests/test_proof_checker.py` and `tests/conftest.py`). Those changes are blocked until M11 moves the Lean checker into
the runner. Run the gate on the dedicated local worker with no skipped checker fixtures;
a passing macOS suite does not replace it. Changes outside those five files do not need it.

`scripts/verify-docker` is required for changes to the worker, runner, Colima and runtime code (`worker_docker.py`, `runner.py`, `colima.py`, `image.py`, `autonomy_runtime.py`). It runs the docker-marked tests against the running runner; `scripts/verify` skips them.

A change is not complete while required verification is failing or unrun. Record why if a required command cannot run.

## Evidence and handoffs

Record decisions, dependencies, blockers, and evidence in Git alongside the affected specification.

Incomplete work must include a handoff a fresh agent can resume without chat history.

Consequential changes need independent adversarial review before acceptance. Reviewers never silently fix code and authors never approve their own changes.
