# Feedback recovery

Feedback stores its journal, per-event owner receipts and a committed journal digest in the owner state. An append first persists a bounded transaction. A crash can leave that transaction before, during or after the journal write. Reads hold while it exists.

Run `hypertrial reconcile-feedback OWNER_STATE` in the owner terminal to reconcile an interrupted append. The command authenticates the retained receipts and checks the transaction, prior journal prefix and replay before finishing the append. Refresh the review after recovery. A recovered presentation remains counted even when its original terminal closed before displaying the result.

If the journal is missing or differs from its committed digest, restore the exact original private state from a verified backup. Do not initialize a new journal or discard receipts. A legacy `feedback.lock` requires investigation and explicit reconciliation because it may belong to an older writer. The new operating-system lock is released when its process exits. Its lock file can remain in place.

These files are protected by the trusted local account. Their hashes detect partial loss and changed bytes while the retained metadata is present. A complete rollback or deletion of all state and its metadata cannot be detected locally. Existing legacy journals are readable and gain a committed digest on their next append.

### Reviewer registry and rollback

Reviewer enrollment records a durable initialization marker. A missing registry after initialization is an integrity failure. Preserve the remaining files and restore a verified backup that includes revocations. Never recreate the registry from the keys offered with a submission. Use `hypertrial reconcile-feedback OWNER_STATE` to finish an interrupted first write or validate an existing pre-marker registry. The command cannot recover deleted revocations from the marker.

A project using a separate shared owner state needs a barrier against legacy writers. The linked project reserves the old journal pathname `owner-feedback-v1/feedback.jsonl` as a private directory. The old journal reader refuses a directory there, preventing a second local weekly allowance. Registration takes the project lock and must preserve any existing local journal. Do not remove the barrier or replace it with an empty file. After a rollback keep the linked project on hold until the shared-state-aware reader is available. To inspect earlier history, use a separate read-only copy from before registration. Never operate two active ledgers.

For the shared owner journal, a protected write or explicit reconciliation reserves the legacy writer lock and places a version header before the event lines. A legacy reader refuses this header before displaying a finding. The logical event bytes, receipt bindings and anchor digests exclude that header. Do not remove the reserved lock. It is part of the stored format. A missing marker, a protected journal without its header or interruption during this first upgrade requires a hold and restoration from a complete verified backup. Keep development state from intermediate builds separate. Reconciliation of a later interrupted event append is a distinct operation.
