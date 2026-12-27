# Checker interface

Each checker request owns the exact inputs needed for its backend and runs through the isolated runner. A completed observation pairs a common receipt with the original evidence. An incomplete operation returns its native error. The caller must retain that failure separately. A failing check is a completed observation when the backend can attribute the failure to the tested operation.

## What the receipt means

- The receipt identifies the backend, artifact, method, coverage, correspondence, body outcome, control outcome, witness status, input pins and digest of the native evidence
- Compare every current pin against the recorded pins. A different, missing or added input precludes reuse. The caller remains responsible for independently obtaining those pins and checking the evidence bytes. No historical receipt establishes present freshness on its own
- The Python adapter retains the original CheckResult and canonical log unchanged. Legacy changed-purpose results can include failed hygiene. A caller must still validate subject reach, the failing control and the witness for each supported obligation
- The queue proof establishes the capacity theorem on the model alone. The proof can have universal coverage there while its correspondence to the implementation remains unknown
- A receipt cannot approve a claim, authorize a transfer, set a release gate or publish a finding. An independently reviewed target, checker and harness are prerequisites for those decisions

The CLI continues writing native Python evidence in its existing format. The common receipt is an in-memory index, serialized on demand for developer trials. Its pins identify the specific checked inputs, not every dependency of the host binary. This interface does not migrate or freeze the historical record schema.

The Go check binds a single root package, each role’s generated source and binary, the input tree, reviewed operation set, subject, toolchain, local image, supplied runner identity and expected mismatched control step. The body may pass or return one attributable mismatch. The witness must pass and the control must fail as specified. Function coverage does not prove the cause of a failure. Go shares the process with its target and requires a cooperative target.

## Current trust boundary

A trusted caller chooses a typed job at runtime. The result includes the common receipt and the native evidence, or an incomplete backend error. No remote request can select host paths or start the runner through this interface.

Each receipt carries an explicit unassessed freshness status. The source pins cover the Rust interpretation logic, embedded Lean helpers, lockfile and configured Docker runner implementation. A custom runner without a configuration digest is marked unattested. Compiled Go binary digests are observed outputs. They cannot be treated as pre-run inputs or authorize binary reuse. The operator must separately verify actual VM, executable and host configuration, external assumptions and current authority. An empty input diff cannot justify reusing a result.

## Comparing a Receipt with Current Inputs

The observation can compare a separately collected, complete current pin set with its recorded inputs. It reports added, missing and changed names in sorted order, recomputes the native evidence digest, and says whether the recorded runner configuration is a valid digest. A matching set and matching evidence establish only that these particular recorded values match. They do not establish the identity or configuration of the active VM, the host executable, the validity of external assumptions, current approval, or correspondence between a model and an implementation. The assessment always leaves freshness and external assumptions unassessed and reuse unauthorized. A fake or unattested runner remains unattested even when every supplied value matches. Go binary outputs are not input pins and cannot silently enter a current input comparison. The caller independently obtains current values and must not copy a stored pin set as proof of current values.

Offline verification exercises each backend's canonical evidence form, changed, added and missing inputs, evidence tampering, unattested runner configurations, model correspondence and the no-reuse result. The common interface does not change stored reports or migrate historical records.
