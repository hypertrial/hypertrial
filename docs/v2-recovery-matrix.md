# Recovery and model-call accounting test map

This map describes development tests. Passing them does not establish recovery at every process-crash boundary, provider charge, host failure or owner session. All listed tests use fakes, disposable state or local test endpoints.

| Boundary | Existing test coverage | Remaining evidence |
| --- | --- | --- |
| Before dispatch | `build.rs` tests stops before a call and a torn intent. `e2e.rs` tests sign-in failure and connection refusal before sending. | An actual process termination at each filesystem sync point has not been exercised. |
| After dispatch, before a response | `e2e.rs` tests a connection closing after dispatch. The reopened run holds the uncertain charge without another send. Rate-limit and overload tests cover both provider paths. | Reconciliation with an actual provider and real charges is outside the offline tests. |
| Response recorded before transfer | `build.rs` tests a reply with its transfer removed, and a torn transfer. Resume records the original cost once and preserves the network. | Broader process-kill tests across every response and retry stage remain open. |
| Journal and index corruption | `journal.rs` rejects duplicate entries, invalid ordering and malformed complete lines. `build.rs` tests torn index and journal lines, missing first lines and outstanding reservations in another run. `recovery_faults.rs` rejects a settlement whose stage differs from its intent on append and replay. | The controls use temporary local state, not actual provider billing records. |
| Revision head and completion | `build.rs` tests a crash after the head moves, a crash before completion, torn completion and a conflicting head. `e2e.rs` tests a head lacking a complete entry and a missing manifest digest. | The tests simulate persisted states. Actual abrupt termination and clean-machine recovery remain open. |
| Competing resumes and writer termination | `recovery_faults.rs` starts two writers against the same target. Exactly one holds the store lock. A separate child process then writes and syncs an intent, prevents a second writer from opening the store, and is killed after reporting readiness. Reopening retains the unsettled call, and a matching settlement survives another reopen. | The child is killed at one selected boundary. Host restart and competing commands against different target stores need separate coverage. |
| Budget and identity | `build.rs` covers budget stops, unresolved charges in another run, a changed cap and a changed provider, model or effort. `e2e.rs` exercises resume flags and budget exhaustion. | Independent reconciliation of provider billing and every retry's attribution remains open. |

The mismatched-stage append test failed before the pairing check was corrected. Both append and replay tests pass with the correction. Do not treat this matrix as acceptance evidence for the full recovery requirement.
