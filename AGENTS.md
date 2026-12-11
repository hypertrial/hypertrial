# Agent entry point

Read [`PROJECT_AGENT.md`](PROJECT_AGENT.md) before implementation for the verification commands.

- Spec first. Before substantial implementation, record the intended behavior, invariants, and verification in the repository, so the scope is readable without chat history.
- Smallest coherent change. Do not silently expand scope. Record unrelated findings separately.
- Independent adversarial review for consequential changes. Reviewers never silently fix code, and authors never approve their own work.
- No change is complete while required verification is failing or unrun. Record why when a required command cannot run.
