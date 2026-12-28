# Go Package Selection

A caller may select one root or nested package directory in a pinned repository snapshot. The selector returns the exact tree digest, root module-file digest, normalized directory, declared package name and ordered member paths, plus a package-local symbol index. The caller must provide the expected full snapshot digest. An empty directory selects the module root. Nested directories must be normalized snapshot paths. The selector inspects source without invoking Go or executing target code.

The root must contain one readable `go.mod` with a single simple, unquoted module directive. An intervening nested `go.mod` or root `go.work` is held because workspace and nested-module semantics are not resolved. The module-file digest is an opaque pin. No dependency resolution or complete interpretation of `go.mod` is claimed. The requested package must contain at least one Go file included under the existing linux/arm64, cgo-disabled scanner. Conflicting declarations, malformed files, duplicate definitions, unsupported directives or unresolved receiver types hold the whole selection. Files excluded by the scanner are not indexed. Each selected source is read through the snapshot digest checks.

Each selected file must have exactly one leading, nonblank package declaration, followed by imports and supported top-level declarations. The scanner holds misplaced or repeated package declarations and top-level statements. A method named `init` is indexed as an ordinary method. Multiple package-level `init` functions remain supported. Synthetic tests exercise these rules both through package selection and whole-snapshot indexing.

Symbols keep the current snapshot-relative `go` namespace. Selection isolates one package and cannot establish Go import resolution, module availability, external dependencies, live build configuration, compatibility or runtime behavior. Whole-snapshot indexing shares the package declaration checks and the distinction between methods and initializers. Selection is advisory and does not grant approval, authorize code execution or claim a schema freeze.

Tests use synthetic modules and cover root and nested packages, multiple files, generic and pointer receivers, wrong tree pins, malformed paths, a nested module boundary, invalid or conflicting package sources, build constraints, cgo, excluded platform files, ambiguous declarations and snapshot changes.

Run `hypertrial inspect-go --repo PATH --revision COMMIT --directory pkg/queue` to inspect the committed package and obtain its snapshot digest. Append `--snapshot-sha256 DIGEST` to require an independently retained digest. The explicit directory form reports the module directive, file digest, selected files and qualified symbol locations under `hypertrial-go-package/1`. It reads the committed tree even if the working copy has changed. Inspection alone does not resolve imports, authorize operations or guarantee package buildability. The original root-only inspection and execution commands remain available.

## Nested execution contract

An optional `--directory pkg/queue` on `observe-go` selects the same pinned package as inspection. The selected package's indexed operations and sentinels are the only allowed trace calls. The runner builds that directory in the pinned whole-module snapshot, with network and toolchain downloads disabled. Imports inside the root module are available when the Go compiler resolves them. Unsupported or missing dependencies, modules, build constraints, ambiguous symbols and an unavailable runner produce incomplete results. Never infer buildability from inspection.

The generated test is overlaid within the selected package. Existing package test files are suppressed, including their `TestMain`. An existing `trace_test.go` is refused. `go list` must place every nonstandard dependency in the main module under `/snapshot`; third-party and replacement modules are incomplete. The observation binds the selected directory, module-file digest, snapshot, test source, harness, binaries, toolchain and local image. Each body, witness and control runs independently, reaches its selected subject and passes the existing output and mismatch checks. A successful run remains advisory evidence about a cooperative target, with coverage and correspondence limits unchanged.

Exercise a nested multi-file package with a method, a local import, a deliberately failing control and a successful witness in the isolated VM. Include wrong package, snapshot and input pins, ambiguous and foreign operations, conflicting overlays, unavailable imports, altered output, and unsupported workspace or nested module as failing controls. Unit tests may use fake runners, but cannot establish buildability or real target execution.

With the isolated runner and pinned Go image, run `python3 engine/scripts/trial_go_cli.py --cli /path/to/hypertrial --image sha256:IMAGE_ID --nested`. The script creates a synthetic multi-file package and local import. Its original target tests contain a `TestMain` that panics if suppression fails. Run the script without `--nested` for the root case.

## Offline feasibility check

The development probe runs a synthetic calendar twice and optionally inspects and attempts the pinned Apache Iceberg-Go v0.1.0 root. Use the existing offline runner, with the same target restrictions as any other observation. Never fetch dependencies. A dependency listing failure, a dependency outside the selected module or a failed build must remain incomplete. Report the stage without relaying target diagnostics. Reject corrupted or truncated logs before interpreting a stage.

The calendar must accept one booking and reject a duplicate. The passing witness chooses another slot. A control expects the duplicate to succeed and must fail at that call. Record the role durations, function coverage and available container memory and scratch observations. Host repetition does not reuse the per-container build cache. Resource measurements are advisory and cannot qualify a check. They may be unavailable on another runtime. A missing measurement receives no resource credit.

Use fresh output directories for each command. The first command checks the synthetic scheduler twice. The second requires a checkout containing the fixed public commit `0921b84b53e3184a1867481bf1e1a22f5a059b5c` and independently pins its source manifest. The probe calls the package-local `optOrReq` operation only if the offline build succeeds. Exit 2 reports an incomplete public observation. Inspect the specific error before attributing the hold to a build stage.

```sh
python3 -B engine/scripts/trial_go_feasibility.py --cli "$CLI" --image "$IMAGE" --output "$OUT/scheduler"
python3 -B engine/scripts/trial_go_feasibility.py --cli "$CLI" --image "$IMAGE" --output "$OUT/iceberg" --iceberg "$ICEBERG"
```

The measured build interval uses Linux uptime readings around compilation and linking. The memory sample reads the container cgroup peak just before reporting. Scratch usage is the final allocated size reported by `du`. It can miss earlier peaks. Function coverage measures each complete role. It cannot attribute all individual steps. Treat the synthetic scheduler and the public development commit as exposed development inputs, and exclude both from scored evaluation.

### Development observation on 28 December 2026

At `7a37eedffb08e635664c8db60f28697bc1da407d` the local CLI digest was `d7ef74ef72335dfd8b5d217335819384651017115d0a0c716a6a0f05b7572f5e` and the Go image was `sha256:f9401bf8ad2b4d1573b6ba33f3458d88109024681f81548fdd2ab1397c8a5216`. The two synthetic scheduler observations took 47.03 and 33.03 seconds alongside other local checks. Each observation compiled three independent roles in the VM. Across all six builds, compilation and linking took 6.42 to 10.98 seconds per role. The largest sampled memory peak was 308,707,328 bytes and the largest final scratch sample was 69,708 KiB. Both bodies and both deliberately failing controls reported 100% function coverage for `calendar.book`. Both witnesses reported 80%. These are repeated development runs with fresh build caches. A warm compiler-cache measurement remains open.

Static inspection of the pinned public root identified 719 operations. The isolated observation stopped at offline dependency listing. Its result was **incomplete**, with no qualifying build, coverage, claim, publication or blocking evidence. The offline profile supports standard library and main-module dependencies only. The failure does not identify a particular missing dependency. These probes cannot establish feasibility on the private scheduler, expressibility on historical fixes, or performance across a real replay.

## Single-job cleanup regression

An isolated live test creates uniquely named, never-started, owner-labelled container and volume fixtures in the approved profile. A live owner must prevent a new launch and retain both objects. After removing the live test fixtures, reuse the same runner. The next launch must remove dead-owner fixtures and complete successfully. No other runner objects may be present for this test.
