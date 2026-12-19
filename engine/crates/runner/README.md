# hypertrial-runner

The Docker runner of the v2 engine. It runs one command inside a container against a target snapshot and reports what
the command did. It is the only way the engine executes anything from a target. The brief is `docs/v2-prototype.md`;
the phase table is in `docs/v2-plan.md`. v1 runs checks the same way (`src/hypertrial/worker_docker.py`, `colima.py`);
this crate follows v1's model and differs where noted below.

The crate drives the Docker CLI of the runner VM: the Colima profile `hypertrial-runner` and its Docker context
`colima-hypertrial-runner`, the same profile v1 uses. It never uses the ambient Docker context, never pulls an image,
never starts the VM or a daemon, and never writes a record. The schema is unstable until the schema freeze in
`docs/v2-plan.md`.

## API

- `Runner` (trait): `availability()`, `image_present(&ImageRef)`, `run(&RunRequest)`.
- `DockerRunner::new()`: the Docker implementation. `with_cancel(CancelHandle)` ties its runs to a handle.
- `CancelHandle`: `new()`, `cancel()`, `is_cancelled()`. Cancelling is sticky: a cancelled handle refuses new runs and
  stops the running one.
- `RunRequest::new(image, argv, snapshot)`, then `with_inputs`, `with_stdin`, `with_env`, `with_workdir`, `with_limits`.
  Every setter validates its value, so a `RunRequest` that exists is one the runner accepts.
- `Limits::new(timeout, memory_mib, cpus, pids, scratch_mib, output_bytes)`, with a `Default` of 300 s, 1024 MiB, 1 CPU,
  256 processes, 256 MiB of scratch and 1 MiB of output per stream.
- `RunResult`: `outcome`, `image_id` (the image that actually ran), `stdout`/`stderr` with truncation flags, `duration`,
  and `log_digest`.
- `Outcome`: `Exited { code }`, `TimedOut`, `OutOfMemory`, `OutputLimitExceeded`.
- `RunError`: `Request` (a refused request), `RunnerUnavailable`, `ImageMissing`, `ImageRefused`,
  `NeverStarted { step, detail }` (the runner failed before the target ran), `Undetermined` (the runner cannot tell what
  happened), `Cancelled`, `CleanupFailed` (a container or volume may still exist).
- `Unavailable`: `CliNotFound`, `CliFailed`, `DaemonUnreachable`, `VmNotRunning`, `VmMismatch`, `HostMounts`,
  `EngineUnsuitable`, each with a reason.
- `log_digest(stdout, stdout_truncated, stderr, stderr_truncated)`: the digest of a run's captured log. The framing is
  per stream, stdout then stderr: the length of the stream as eight big-endian bytes, the stream's bytes, then one byte
  that is 1 when the stream was truncated and 0 when not.
- `FakeRunner` and `DockerRunner::with_program(path)` exist only with the `fake` cargo feature. Production builds cannot
  skip the VM check.
- `MAX_CONCURRENT_RUNS` (1), `RUNNER_CONTEXT`, `RUNNER_PROFILE`, `RUNNER_START_COMMAND`.

Container paths are fixed: the snapshot at `/snapshot` and the inputs at `/inputs` (both read-only), and the scratch
tmpfs at `/scratch` (writable, and the default working directory, `HOME` and `TMPDIR`).

## The VM

Before every run, `availability()` checks the VM as v1 does:

- the profile exists and is `Running` (`colima list --json`);
- its CPUs, memory and disk match the pins (8 CPUs, 16 GiB, 60 GiB);
- the Docker context's endpoint is the VM's own socket (`colima status --json`, both canonicalized);
- the VM shares no host directory: a probe reads the VM's mount table and reports `unshared` only when every mount is a
  system filesystem, a container's own, or containerd's;
- the engine is `linux/arm64` and can enforce memory, CPU and process limits (`docker info`). A daemon that cannot is
  refused, not warned about.

The VM is started by hand with v1's command (`RUNNER_START_COMMAND`):

```text
colima start hypertrial-runner --runtime docker --vm-type vz --arch aarch64 \
  --cpu 8 --memory 16 --disk 60 --mount none --port-forwarder none --activate=false
```

`--mount none` is what makes the VM share no host directory. `--activate=false` keeps the user's current Docker context.

## How a run works

1. Availability and the image are checked: the image must be present locally, `linux/arm64`, and must not declare
   `VOLUME`s. The runner never pulls.
2. Leftovers from earlier processes are removed once per process: containers and volumes that carry the runner label
   and whose creating process is gone.
3. The snapshot and inputs are archived in memory as USTAR, with every entry owned by root and never writable.
   Symbolic links, special files and non-UTF-8 names are refused, not followed. The archive is capped at 256 MiB.
4. The run waits for the single slot (`MAX_CONCURRENT_RUNS`, a per-process gate that a cancel interrupts).
5. A volume per tree is created. A never-started helper container holds those volumes, and the archive is copied into it
   with `docker cp`.
6. The target is created with `--read-only`, the volumes mounted `readonly`, and the scratch tmpfs. It is started with
   `start --attach --interactive`, and standard input is delivered on that connection.
7. The target's state is read (`container inspect`). A run ends by the target's own exit, a timeout, an output overflow
   or a cancel, and each of those stops the container.
8. The target, the helper and both volumes are removed by name, and each removal is confirmed by listing. Removal runs on
   every path, and its failure takes precedence over the result.
9. The result is decided from the state (see `result::decide`): a start error or a `created` state is `NeverStarted`;
   `OOMKilled` is `OutOfMemory`; a plain 137 is `Exited { 137 }`.

The target is never run with `--rm`, so its state is still there to read. The name is chosen before the first create,
so cleanup reaches a container that was created even when the timeout fires before the runner has its id.

Every container and volume carries `org.hypertrial.runner=1` and `org.hypertrial.runner.owner=<pid>`.

## The default `create` arguments

Built by `create_args` in `src/args.rs`. The fixed part is:

```
create --interactive --pull never --network none --read-only --cap-drop ALL
--security-opt no-new-privileges --user 65534:65534 --log-driver none --no-healthcheck
--ulimit core=0 --name <name> --label org.hypertrial.runner=1 --label org.hypertrial.runner.owner=<pid>
--cpus 1 --memory 1024m --memory-swap 1024m --pids-limit 256
--tmpfs /scratch:rw,exec,nosuid,nodev,size=256m,mode=1777
--mount type=volume,source=<name>-snapshot,target=/snapshot,readonly
--env HOME=/scratch --env TMPDIR=/scratch [--env KEY=VALUE ...] --workdir /scratch --entrypoint ""
<image> <argv...>
```

There is no `--privileged`, no `--cap-add`, no device, no host namespace, no bind mount and no `-v`.

## Guarantees and the evidence for each

The live column is from `tests/docker.rs` run against the runner VM (engine 29.5.2, linux/aarch64). Each test is
`#[ignore]`d and fails rather than skips when its preconditions are missing.

- **No network.** `--network none`. Live: only `lo` exists.
- **Read-only root.** `--read-only`. Live: a write to `/etc` fails.
- **Snapshot and inputs read-only to the target.** Each is a volume mounted `readonly`, filled as root. Live: the file
  is `0 444` (root-owned), and a write to `/snapshot` and to `/inputs` fails.
- **Non-root, no capabilities, no new privileges.** Live: `id -u` is `65534`, `CapEff` is all zero, `NoNewPrivs` is 1.
- **Environment is the allowlist.** Only `HOME`, `TMPDIR`, the allowlisted `LANG`, `LC_ALL`, `PATH`, `TZ`, and what the
  image itself declares reach the target. Live: `env` shows only those keys and Docker's `HOSTNAME`.
- **Process limit.** Live: with `--pids-limit 32`, a background-process loop stopped after 31 starts with `Cannot fork`.
- **Memory limit.** Live: an allocation loop under a 64 MiB limit is `OutOfMemory` (the container's `OOMKilled` is true).
- **Timeout.** Live: `sleep 120` under a 2 s timeout is `TimedOut` in under a minute, and no container remains.
- **Output limit.** Live: `head -c 5000000` under a 1000-byte limit is `OutputLimitExceeded`, with exactly 1000 bytes and
  the truncation flag set.
- **Standard input.** Live: `cat` returns the bytes given with `with_stdin`.
- **Runner errors are not target exits.** Live: a missing `argv[0]` is `NeverStarted { step: "start" }`, and a create the
  daemon refuses (64 CPUs on an 8-CPU VM) is `NeverStarted { step: "create" }`.
- **Volumes refused.** Live: an image declaring `VOLUME /data` is `ImageRefused`.
- **Missing image is not pulled.** Live: an unknown image ID is `ImageMissing`.
- **No leftovers.** Live: after every test, `docker ps -a` and `docker volume ls` filtered by the label are empty.
- **Cancellation** and **the startup sweep** are covered by the fake-CLI tests (`tests/fake_docker.rs`), not live.

## Threat model

The target is hostile: its snapshot files and the command it is given can be anything.

It **can**:
- run arbitrary code inside the container, against the snapshot, inputs and image it can read;
- use CPU, memory, processes and scratch up to the limits, and no more;
- read everything in the snapshot, the inputs and the image;
- write into scratch (tmpfs), which is removed with the container;
- print up to the output limit to each stream, and print anything it likes;
- exit with any status. A status of 137 is `Exited { 137 }`, not `OutOfMemory`; only `OOMKilled` is reported as memory.

It **cannot**, by design:
- reach a network, gain capabilities, escalate privileges, or write to the root filesystem, the snapshot or the inputs;
- see the host environment, the host's Docker configuration, or any host directory;
- make the runner report a runner error as its own exit: a failure before the target runs, or a daemon that loses the
  connection while the target might still run, is an error, not an exit status.

## Limits and constants

- `MAX_CONCURRENT_RUNS = 1`: container runs are serialized within one process. This is a conservative default; raise it
  only after measuring the VM under load. The gate is per process.
- `MAX_STAGED_BYTES = 256 MiB`: the archive for one run is capped.
- `CONTROL_TIMEOUT = 30 s` for control commands; `STAGE_TIMEOUT = 120 s` for the copy; `CLEANUP_ATTEMPTS = 5` removals,
  200 ms apart.
- Limit ranges: timeout 1 s to 24 h; memory 6 to 65536 MiB; CPUs 1 to 64; processes 1 to 65536; scratch 1 to 65536 MiB;
  output 1 B to 1 GiB. A CPU count above the VM's 8 is refused by the daemon at create.
- The sweep runs once per process and removes only objects whose creating process is gone (pid reuse can keep one alive
  until the pid is reused and gone).

## Deviations from v1

- **The snapshot is delivered through a volume, not into the target.** The daemon refuses `docker cp` into a container
  whose root filesystem is read-only (`container rootfs is marked read-only`), so the copy goes into a helper's volume and
  the target mounts it `readonly`. v1 streams its tree into a writable tmpfs at `/work`, so the target can write to its
  snapshot; this runner does not.
- **Owner-labelled, sweep-on-start cleanup** is added. v1 relies on `--rm`.
- **The image build does not pass `--pull`.** v1's image build does. The base is pinned by digest, so the build fetches
  the same bytes either way, but a stale local base is not refreshed.

## The image

`images/python/Dockerfile` builds the image the tests and the engine run. It is a Python 3.14.5 image pinned by digest
and by version. The base is `debian:trixie-slim` pinned by digest (the digest v1 pins). The apt packages are
`ca-certificates=20250419+deb13u1` and `curl=8.14.1-2+deb13u7`. The uv release is 0.11.13, verified against its SHA-256.

Build it in the runner VM, after the VM is running:

```text
docker --context colima-hypertrial-runner build --platform linux/arm64 --provenance=false --sbom=false \
  --iidfile <file> -t hypertrial-runner-python:3.14 engine/crates/runner/images/python
```

A build downloads: the Debian base image by digest (if not cached); the Debian packages above from the Debian mirror;
the uv 0.11.13 aarch64 release from GitHub; and the CPython 3.14.5 build that `uv python install` fetches from
python-build-standalone on GitHub. Nothing else is fetched.

## Verification

Unit and fake-CLI tests need no daemon and run with the workspace:

```text
cargo test --locked -p hypertrial-runner
```

The live tests need the running VM and a local image. They never skip: a missing precondition fails the test.

```text
HYPERTRIAL_RUNNER_TEST_IMAGE=sha256:<id of hypertrial-runner-python:3.14> \
HYPERTRIAL_RUNNER_VOLUME_TEST_IMAGE=sha256:<id of an image that declares VOLUME /data> \
  cargo test --locked -p hypertrial-runner --test docker -- --ignored --test-threads=1
```

The volume-declaring image is any local image built `FROM` the runner image with a `VOLUME` line. Its ID is what
`HYPERTRIAL_RUNNER_VOLUME_TEST_IMAGE` names.
