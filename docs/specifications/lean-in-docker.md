# Lean in Docker everywhere; wider proof policy hash

Status: implemented; gates passed 2026-12-09 (verify, verify-docker).
Decision: Owner, 2026-12-09 (M10 B2 and M11 open items). No host Lean remains:
the Polaris formal gate and the plain `lean` engine both run in the pinned
runner image `mentat-lean:4.35.0` (`proof_checker.lean_image()`), as the M11
proof checker already does. `policy_sha256` covers the checker code and the
container isolation flags.

## Facts (read 2026-12-09)
- The Polaris pack (`showcases/polaris/pack/lean/`) has one `lean_lib`
  (`Main`), no `require`, no manifest; `Main.lean` imports only `Std`. It
  needs no network or Mathlib. Its `lean-toolchain` pins `v4.31.0`, and
  `polaris/formal.py:118-141` checks that file and `lean --version` against
  `project_formal.LEAN_VERSION = "4.31.0"`.
- The image has no elan; only Lean 4.35.0 at `/opt/lean`. `lean-toolchain` is
  not read inside it.
- Host-Lean call sites: `polaris/formal.py:128,142,155`; `polaris/cli.py:62-76`
  (`doctor` needs `lean`/`lake` on PATH); `scripts/smoke_runtime.py:66-81`;
  `project_formal.py` `_probe_lean`, elan `--print-prefix`, `which("lean")`,
  `lean --deps`, `lean -o`, host `leanchecker`, `lean --run Audit.lean`.
- `proof_checker.py:96` hashes `_STEP + LEAN + PARSER_SOURCE +
  EXPORTER_SOURCE + AUDIT_SOURCE` with no separators. Not covered: the step
  commands in `_judge`, `_comparator_project`, the `--read-only`/tmpfs/ulimit
  flags, `runner.isolation_flags`, the verdict logic; `_LIMITS["cpus"]` is
  missing from the identity `limits`.

## Intended behavior

### Polaris
- `lean-toolchain` becomes `leanprover/lean4:v4.35.0`; `formal.py` checks it
  and the version line against `image_templates.LEAN_VERSION`.
- The gate runs as one `proof_checker._step(lean_image(), ["sh", "-c",
  "lean --version && lake build && lake env lean Check.lean"], <pack files>,
  ..., deadline)` and parses its output as today. A runner or image error
  (`ValueError`, `colima.RunnerError`) gives `incomplete` with the reason;
  the result records `image_id`.
- `Main.lean` is fixed only if 4.35 rejects it (record any renamed lemma).
- `polaris doctor` and `scripts/smoke_runtime.py` no longer require host
  `lean`/`lake`; they require the runner and the Lean image instead.

### Plain `lean` engine (`project_formal.py`)
- The four host steps (`lean --deps`, `lean -o`, `leanchecker`, `lean --run
  Audit.lean`) run through `proof_checker._step` in the image with
  `LEAN_PATH=/work` and libdir `/opt/lean/lib/lean`.
- `tool_info` for `lean` returns `{version, image_id}`; `LEAN_VERSION`,
  elan probing and host `which("lean")` are removed from this module.
- The identifier regex comment is re-checked against Lean 4.35.

### Proof policy hash (`proof_checker.py`)
- `policy_sha256` = sha256 of a JSON list: the sha256 of each checker module
  file (`proof_checker.py`, `proof_lean.py`, `canonical.py`, `runner.py`,
  `worker_docker.py`, `process.py`) captured at import, plus `_STEP` and
  `LEAN`. `runner.py` covers the isolation flags. `checker_identity()`
  refuses with "restart required" if any of those files changes on disk after
  import, so the hash always names the code that is running.
- The step wrapper kills every process a step left behind before it
  collects `code`, `out` and `err`.
- The identity `limits` include `cpus`, read from `_LIMITS` (no separate
  literals).
- Existing campaigns and saved identities become stale. That is intended; no
  migration.

## Invariants
- No test, gate or smoke run needs `lean`, `lake` or `elan` on the host PATH.
- Proof checking behavior and verdicts are unchanged apart from the hash.
- Docker-marked tests run under `scripts/verify-docker` with no skips.

## Verification
- Unit: tests pinned to 4.31 updated (`test_proof_checker.py:351`,
  `test_trial_workflow.py:270`, `test_verify_characterization.py:268`,
  `test_lean_audit_imports.py`, `test_smoke_runtime.py:56-97`,
  `test_lean_image.py`); tests prove `policy_sha256` changes with any
  listed module's digest and that on-disk drift needs a restart.
- Docker: the Polaris formal gate passes in the image; one plain `lean`
  engine check passes in the image.
- Gates: `scripts/verify`, `scripts/verify-docker`, `pnpm smoke`, CI.
- Acceptance: M10 Polaris `spec check → approve → verify → accept` in a real
  pty with no host Lean; records in `mentat-runs/m10-acceptance/`.
