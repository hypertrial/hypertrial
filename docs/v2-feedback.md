# Replayable feedback

A trusted journal can replay versioned owner-specific events through `review::feedback`. Each event has an immutable ID, consecutive sequence and nondecreasing owner-defined week. Exact duplicate events are idempotent. Conflicting IDs, repeated finding occurrences, missing events, invalid transitions and nonchronological input stop the replay.

A presentation requires an independently verified confirmation and consumes one unit of the weekly attention limit regardless of category or potential blocking status. The verifier must check the pinned finding, category and evidence. A disabled category is held until an explicit owner re-enable. Each finding may have one response, and silence is counted separately. Active review seconds can be recorded for answered and unanswered findings. Each finding has one time entry, either in the answer or as a separate review event. Category metrics use the same underlying review policy. Missed bugs are counted by unique occurrence. Retention records describe explicit transitions for individual claim IDs.

The pure API neither authenticates the journal nor creates owner decisions. It is a typed contract for a future storage bridge, not a persistent ledger or a reason to block changes. The calling system must authenticate personal actions and independently validate missed bugs, claim decisions, review identity, evidence and category revision pins. No feedback event changes a historic decision or grants authority to publish or enforce.

## Local journal

The local journal stores canonical versioned event lines and requires a caller-provided authenticator for every recorded event. A writer creates an exclusive lock and checks the digest of the complete previous journal before appending. It refuses malformed, incomplete or oversized input and stale tips. A torn append or abandoned lock requires explicit operator recovery. The caller must protect the trusted local directory and supply real owner authentication and evidence verification.

## Shadow decisions

A Fix records usefulness only. To evaluate hypothetical blocking offline, replay the authenticated journal and supply independent outcomes to `Report::with_shadow_audits`. Each assessment must name a unique shown occurrence, a unique digest of evidence bound to that occurrence and whether the hypothetical block was incorrect. The verifier must independently check the judgment, its scope and evidence. A caller-supplied boolean alone does not establish those facts. The engine rejects duplicate or unknown occurrences, reused evidence or unverifiable outcomes.

The conservative policy requires independent coverage of every presentation in the current category revision, including unanswered presentations. It requires zero incorrect blocks in that revision, at least 20 answered findings and no Not useful responses among the latest 20. A prior category's assessments cannot earn eligibility after reactivation. A full window of Fix responses without the independent assessments leaves eligibility false.

The application has no live audit importer or enforcement path. Its local journal alone never earns a shadow block. An eligible personally approved break with a matching prior pass may still rank above other advisory findings. Replaying a journal or verifying an audit grants no permission to block.
