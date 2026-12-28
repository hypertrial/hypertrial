# Lean Full-Queue Obligation

The bounded queue model has a second reviewed theorem. When a queue is full or over capacity, enqueue leaves its size unchanged. The theorem uses the same embedded transition as the capacity proof. The accepted statement, theorem name, challenge digest, policy and comparator are fixed by the adapter. The caller supplies only a pinned image, reviewed challenge digest, a bounded proof script and a concrete trace.

Both reviewed obligations use the same parser, control and witness checks, isolated elaboration, export, kernel replay, dependency audit and theorem comparison. The established capacity entry point and receipt format remain unchanged. A full-queue receipt identifies its separate challenge, solution and policy. Neither result establishes correspondence to an implementation. Callers must not derive approval or reuse from either result alone.

Offline tests refuse a challenge for the wrong obligation, an unsafe proof, an absent or unpinned image and failures at every isolated stage. A separately ignored VM test runs both obligations with the local pinned Lean image, validates each receipt and rejects a false concrete trace. The VM test is opt-in and must run serially on the designated runner. A real VM result and independent review remain required.
