# Journal Test Isolation

On macOS a child created by fork holds a copy of each open descriptor until exec, including a close-on-exec descriptor. A fork concurrent with a test's temporary journal lock can therefore prolong the lock after the test thread closes its own copy. A locally controlled fork and exec demonstrated the contention. It did not identify the lock holder in a prior intermittent test failure.

The journal unit tests and the Go command test share a test-only mutex while they hold temporary journal locks or launch Git. This reduces one identified source of cross-test contention. The production nonblocking locks and refusal on contention are unchanged. Other tests that launch child processes must also coordinate if they run concurrently in this same unit-test process.
