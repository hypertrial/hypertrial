# A generator deferral that names a defect is nominated for reproduction

Decided by the owner on 2026-12-05.

## Context

In a local Audit a verification reviewer that defers and names a defect on a reviewed requirement
starts the reproduction chain (prepare, review, reproduce, confirm, adjudicate). A verification
generator that defers for the same reason only left an inconclusive gap: reviewers never saw a
proposal, so nothing was nominated and the suspected defect was never tested. The application
run on engine d125aef failed convergence items 4 and 5 this way.

## Decision

A `generate_verification` deferral in a local Audit that names a defect on a requirement of the
accepted checkpoint is nominated for reproduction under the same rule as a reviewer deferral.
The deferral itself is still recorded, and its changes and command requests are still discarded.
A deferral without a usable defect is unchanged.

## Consequences

The generator can spend session time and cost on a reproduction it asked for. The existing bounds
apply: one reproduction attempt per nomination and one correction round.
