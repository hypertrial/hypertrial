# Journal Test Isolation

On macOS a child created by fork holds a copy of each open descriptor until exec, including a close-on-exec descriptor. A fork concurrent with a test's temporary journal lock can therefore prolong the lock after the test thread closes its own copy. A locally controlled fork and exec demonstrated the contention. It did not identify the lock holder in a prior intermittent test failure.

The journal, inbox, recovery-status store and Git-backed Go command tests share a test-only mutex while they hold temporary journal locks or launch Git. This reduces one identified source of cross-test contention. The production nonblocking locks and refusal on contention are unchanged. Other tests that launch child processes must also coordinate if they run concurrently in this same unit-test process.

The first eight-thread repeat exposed transient lock failures in the inbox and recovery-status tests after the journal tests had been isolated. Include those store and ledger fixtures in the same critical section. Exercise the contention control and repeat the complete CLI library tests with eight threads. No production lock is retried or bypassed.

## Feedback journal

The owner draft at `5c7d2028` hit `WouldBlock` while the interrupted-transaction test reacquired its journal lock. The same failure occurred with only that test and the two Python harness tests in the orchestration library. All 13 feedback tests passed in 16 repetitions without the Python launchers. These diagnostic runs do not replace the full gate.

Run the new recovery cases in the separate `feedback_recovery` integration test binary. It exercises the public journal API against disposable interrupted-write fixtures. The existing Python launchers and the two-writer race stay in the library tests. Neither process can inherit the other process's open file descriptors. Run both test binaries with eight and sixteen test threads, then repeat both repository gates. Do not retry a refused production lock.
