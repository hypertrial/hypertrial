# Bounded Specification-Model Trial

This development API tests checks from a validated network against a fixed, capacity-one queue model and two fixed alternatives. It supports only the `spec_trial.Queue.enqueue` subject, capacity one and integer values zero and one. Each trace must construct one queue and call enqueue once or twice, with literal values and returns and no observations, saved values or repetitions. Unsupported traces are refused before execution. A caller must establish that these model semantics represent the intended claim before treating a result as relevant. The subject is synthetic and this adapter does not yet map arbitrary project symbols to a shared, owner-accepted model.

The reference model accepts the first item and returns true, then rejects another and returns false. `ExtraItem` accepts the second item. `FalseSuccess` inserts the first item and returns false. These alternatives differ from the reference on concrete sequences in the declared domain. They are candidate behaviors, not evidence that a real system permits them.

The trial selects all checks linked to every directly derived obligation of one stated and corroborated claim, and refuses claims that depend on other claims. Missing obligations or checks, more than eight checks, an unknown runner or image, an inadequate budget, failing controls, unreachable witnesses, absent subject coverage, incomplete execution or a failing reference model stop the trial without a survivor. Each check runs unchanged on the reference and alternative with its own control and witness. A complete alternative is a proposed gap only when every check passes. A rejected alternative means at least one check failed, without claiming exactly which internal behavior caused the mismatch.

The claim status in the input network is a recorded assertion. The caller must independently validate its provenance, supporting evidence and fidelity before using a survivor as a proposal. The caller supplies a fresh unpredictable nonce for every check and protects the staging directory. Runner configuration pins identify the configured runner, not the VM or host executable bytes. Python models and harness run in the same interpreter, and this experiment relies on the fixed cooperative models. No result is a finding, approval, production proof, mutant score or authority to block. The trial says nothing about unrecorded obligations, semantic dependencies, other subjects or general specification coverage.

With the isolated runner already configured, a pinned local Python image and no provider calls, run the synthetic test serially:

```sh
HYPERTRIAL_ADAPTERS_TEST_IMAGE=sha256:ca0acbce7a9875a9754242b734e8c8dfba114a9e7791669cf32eb2108ca7aff3 cargo test --offline --locked --manifest-path engine/Cargo.toml -p hypertrial-adapters --test spec_trial -- --include-ignored --test-threads=1
```
