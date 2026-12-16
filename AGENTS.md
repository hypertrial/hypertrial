# Agent entry point

Follow [Hypertrial Make v0.1.0](https://github.com/hypertrial/standards/blob/v0.1.0/standards/make.md).
Read the local command mapping in README before running checks. Report required checks that failed, could not run or gave inconclusive results.

Read [`PROJECT_AGENT.md`](PROJECT_AGENT.md) before implementation for the verification commands, and [`docs/v1-design.md`](docs/v1-design.md), the specification every change is written against.

- Spec first. Before substantial implementation, record the intended behavior, invariants, and verification in the repository, so the scope is readable without chat history.
- Smallest coherent change. Do not silently expand scope. Record unrelated findings separately.
- Independent adversarial review for consequential changes. Reviewers never silently fix code, and authors never approve their own work.
- No change is complete while required verification is failing or unrun. Record why when a required command cannot run.
