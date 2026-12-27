# Replayable feedback

A trusted journal can replay versioned owner-specific events through `review::feedback`. Each event has an immutable ID, consecutive sequence and nondecreasing owner-defined week. Exact duplicate events are idempotent. Conflicting IDs, repeated finding occurrences, missing events, invalid transitions and nonchronological input stop the replay.

A presentation requires an independently verified confirmation and consumes one unit of the weekly attention limit regardless of category or potential blocking status. The verifier must check the pinned finding, category and evidence. A disabled category is held until an explicit owner re-enable. Each finding may have one response, and silence is counted separately. Active review seconds can be recorded for answered and unanswered findings. Each finding has one time entry, either in the answer or as a separate review event. Category metrics use the same underlying review policy. Missed bugs are counted by unique occurrence. Retention records describe explicit transitions for individual claim IDs.

The pure API neither authenticates the journal nor creates owner decisions. It is a typed contract for a future storage bridge, not a persistent ledger or a reason to block changes. The calling system must authenticate personal actions and independently validate missed bugs, claim decisions, review identity, evidence and category revision pins. No feedback event changes a historic decision or grants authority to publish or enforce.

## Local journal

The local journal stores canonical versioned event lines and requires a caller-provided authenticator for every recorded event. A writer creates an exclusive lock and checks the digest of the complete previous journal before appending. It refuses malformed, incomplete or oversized input and stale tips. A torn append or abandoned lock requires explicit operator recovery. The caller must protect the trusted local directory and supply real owner authentication and evidence verification.
