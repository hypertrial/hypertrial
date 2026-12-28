# Controlled Python and Go queue mapping

`queue-mapping` runs three checks in the configured isolated runner, in order. The Python unittest fixture and Go trace each start with an empty queue of capacity two. They put two items, attempt a third and check the contents after every operation. The checked sizes are `1,2,2`. Each language check includes a separate failing control and a passing witness. The Lean checker uses that exact capacity and sequence with its pinned `enqueueSize` function, theorem, challenge and proof. It checks a separate invalid control and performs its normal replay and axiom audit.

The resulting JSON binds fixture, test, trace, source, runner, image and model evidence. A complete result requires all three runs and unchanged source snapshots. Any incomplete run holds the mapping. The Python test uses an existing-test observation, so its evidence reports each test outcome. The Go and Lean portions include their common checker receipts.

Run the development trial using local image IDs after building the CLI and starting the approved runner.

```sh
python3 engine/scripts/trial_queue_mapping.py --cli engine/target/debug/hypertrial --python-image "$PYTHON_IMAGE" --go-image "$GO_IMAGE" --lean-image "$LEAN_IMAGE"
```

The command uses disposable, embedded synthetic targets. Its fixed assertions describe the mapping from each queue's contents to its size. These assertions do not establish correctness of other queue operations or real projects. Both language targets share their process with the observation harness, so this evidence assumes cooperative code. The model, tests, mapping and harness require personal engineering acceptance before being used for an assurance claim. No approval, blocking or publication follows from the trial.
