# Isolated Go Observations

`observe-go` executes a reviewed structured trace against a selected Go package at a full pinned Git revision. For a nested package supply [the same relative directory](v2-go-package-selection.md) to both commands. First run `hypertrial inspect-go --repo PATH --revision COMMIT`. It lists the snapshot digest, package, uniquely resolved operation names and candidate assignments, without running a target or a runner. Candidate assignments need not be error values. Then provide the returned snapshot digest to `observe-go`, along with the repository path, revision, pinned local image ID and the SHA-256 digest of the exact standard input bytes. Input is limited to 256 KiB and JSON objects cannot contain repeated keys at any depth. All three traces must pass source generation before the first runner call. Revision and snapshot pins prevent a request prepared for another tree from being reused. The input digest binds the selected directory, package, subject, control, toolchain and all three traces. Set the top-level `directory` field to the same snapshot-relative path as `--directory`. A missing field or an empty string authorizes only the module root. The command rejects a different directory before execution, even when both packages have the same name and API.

The command indexes the copied snapshot using the fixed Linux arm64 Go scanner. It resolves every called function or method to one uniquely indexed selected-package definition of the same kind and resolves every named error sentinel to one selected-package binding. It builds the allowed operation set from these calls. Unresolved, ambiguous, misclassified or unsupported declarations stop before execution. The adapter checks exact package identity, the subject call in every role, and a failing control at that call. The Go compiler checks signatures and sentinel types inside the isolated runner.

The output contains the pinned revision, reviewed input digest, native observations and the common checker receipt. An incomplete run returns an error and no observation. Results remain advisory and require a cooperative target. The receipt alone does not validate the stated behavior, establish current freshness, grant an approval, publish a finding or authorize enforcement.

Verification covers byte pin mismatch, truncated input, revision and image parsing, package and operation resolution, unknown and duplicate symbols, faulted files, sentinels, common receipt pins and incomplete runner output. The VM execution trial uses only an explicit synthetic queue fixture and the previously pinned local image. No provider calls are made.

A reviewed request is JSON in a file. Each trace has `package` and `steps` fields. Steps use the bounded `GoStep` vocabulary in `engine/crates/adapters/src/go_trace.rs`. A method call specifies its saved receiver, receiver type, pointer flag, method, arguments and expected return positions. Set `subject` to a listed operation and supply the body, passing witness, intentionally failing control, zero-based `control_step`, expected `control_mismatch` and exact `toolchain` such as `go1.27.4`.

```sh
hypertrial inspect-go --repo "$REPO" --revision "$REVISION"
shasum -a 256 reviewed-trace.json
hypertrial observe-go --repo "$REPO" --revision "$REVISION" --snapshot-sha256 "$SNAPSHOT" --image "$IMAGE" --input-sha256 "$INPUT_SHA256" < reviewed-trace.json
```

The digest from `inspect-go` is the Git snapshot manifest digest. The SHA-256 must cover the exact file including any trailing newline. `inspect-go` lists only uniquely resolved operations. Check the source before treating a candidate assignment as an error sentinel.
