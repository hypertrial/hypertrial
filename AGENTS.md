# Agent entry point

Follow [Hypertrial Make v0.1.0](https://github.com/hypertrial/standards/blob/v0.1.0/standards/make.md).
Read the local command mapping in README before running checks. Report required checks that failed, could not run or gave inconclusive results.

Read [`PROJECT_AGENT.md`](PROJECT_AGENT.md) before implementation for the verification commands, and the specification the change is written against:

- `engine/` and `ui/` (v2): [`docs/v2-plan.md`](docs/v2-plan.md) and the brief for the current phase, starting with [`docs/v2-prototype.md`](docs/v2-prototype.md).
- `src/hypertrial`, `duke/` and their tests (v1): [`docs/design.md`](docs/design.md). v1 is frozen at tag `v1.1.0` plus the commits on `main` as of 2026-12-18. Do not change it.


- Spec first. Before substantial implementation, record the intended behavior, invariants, and verification in the repository, so the scope is readable without chat history.
- Smallest coherent change. Do not silently expand scope. Record unrelated findings separately.
- Independent adversarial review for consequential changes. Reviewers never silently fix code, and authors never approve their own work.
- No change is complete while required verification is failing or unrun. Record why when a required command cannot run.
