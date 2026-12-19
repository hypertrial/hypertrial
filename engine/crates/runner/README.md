# hypertrial-runner

The Docker runner of the v2 engine. It runs one command inside a container against a target snapshot and reports what
happened. It is the only way the engine executes anything from a target. The brief is `docs/v2-prototype.md`; the
phase table is in `docs/v2-plan.md`. v1 ran checks the same way (`src/hypertrial/worker_docker.py`, `colima.py`); this
crate ports the isolation ideas, not the code.

The crate shells out to the `docker` CLI. It never pulls an image, never starts Colima or a daemon, and never writes a
record. The schema is unstable until the schema freeze in `docs/v2-plan.md`.

## API

- `Runner` (trait): `availability()`, `image_present(&ImageRef)`, `run(&RunRequest)`.
- `DockerRunner`: the Docker implementation. `new()` uses `docker` from `PATH` and the CLI's current context;
  `with_program(path)` and `with_context(name)` select another CLI or context (Colima's context, for example).
- `FakeRunner`: an in-process runner with scripted results, for other crates' tests. It records the requests it gets.
- `RunRequest::new(image, argv, snapshot)`, then `with_inputs`, `with_stdin`, `with_env`, `with_workdir`, `with_limits`.
  Every setter validates its value, so a `RunRequest` that exists is one the runner accepts.
- `Limits::new(timeout, memory_mib, cpus, pids, scratch_mib, output_bytes)`, with a `Default`.
- `RunResult`: `outcome`, `stdout`/`stderr` with truncation flags, `duration`, and `log_digest`.
- `Outcome`: `Exited { code }`, `TimedOut`, `OutOfMemory`, `OutputLimitExceeded`.
- `RunError`: a refused request, an unavailable runner, a missing image, a client failure, or a cleanup failure.
- `Unavailable`: `CliNotFound`, `CliFailed`, `DaemonUnreachable`, each with a reason.
- `log_digest(stdout, stderr)`: the digest of a run's captured log, as a `hypertrial_contracts::Digest`.

Container paths are fixed: the snapshot at `/snapshot` (read-only), the inputs at `/inputs` (read-only), and the scratch
tmpfs at `/scratch` (writable, and the default working directory, `HOME` and `TMPDIR`).

## The default `docker run` arguments

Built by `docker_run_args` in `src/docker.rs` for a default request, with the snapshot at a temporary directory and
`argv` of `python3 -I -c print(1)`. The container name is a placeholder here; the runner generates a unique one.

```
run --rm --interactive --pull never --network none --read-only --cap-drop ALL
--security-opt no-new-privileges --user 65534:65534 --log-driver none --no-healthcheck
--name hypertrial-run-<name> --cpus 1 --memory 1024m --memory-swap 1024m --pids-limit 256
--mount type=bind,source=<snapshot>,target=/snapshot,readonly
--tmpfs /scratch:rw,exec,nosuid,nodev,size=256m,mode=1777
--env HOME=/scratch --env TMPDIR=/scratch --workdir /scratch --entrypoint ""
docker.io/library/python@sha256:<digest> python3 -I -c print(1)
```

A request with inputs adds a second `--mount ... target=/inputs,readonly`. Each allowlisted variable adds one
`--env KEY=VALUE`. Nothing else is added: no `--privileged`, no `--env KEY` without a value, no `-v`, no host namespace.

## Guarantees

Each is set in the argument list, and a unit test inspects the arguments for it:

- **No network.** `--network none`. Inside, only `lo` exists.
- **Read-only root and snapshot.** `--read-only`; the snapshot is a read-only bind mount.
- **No capabilities.** `--cap-drop ALL` and `--security-opt no-new-privileges`.
- **Non-root.** `--user 65534:65534`.
- **No host environment.** Every variable is `--env KEY=VALUE` from the runner or the allowlist (`LANG`, `LC_ALL`,
  `PATH`, `TZ`). Nothing is inherited.
- **Not privileged, no extra mounts.** No `--privileged`, devices, host namespaces, or volumes beyond the snapshot,
  the optional inputs and the scratch tmpfs.
- **Pinned image, never pulled.** The image is `repository@sha256:...` or `sha256:<id>`. A tag is refused. `--pull never`.
- **No shell.** `argv` is passed as given, after the image. The image's entrypoint is cleared.
- **Removal.** `--rm` and a unique `hypertrial-run-<random>` name. On every path that ends a run, the runner kills the
  client and the container (if it stopped the run), removes the container by name, and lists by name to confirm it
  is gone. A container that cannot be confirmed gone is a `CleanupFailed` error.
- **Limits.** Timeout, memory (swap disabled), CPUs, processes, scratch size and captured output. A timeout or an
  output overflow stops the run and removes the container.
- **Refusals before anything runs.** A tag, a relative or missing snapshot path, an empty argv, a non-allowlisted
  environment key, and a NUL byte are refused with a typed error.

## Threat model

The target is hostile: its snapshot files and the command it is given can be anything.

It **can**:
- run arbitrary code inside the container, against the snapshot and inputs it can read;
- use CPU, memory, processes and scratch up to the limits, and no more;
- read everything in the snapshot, the inputs and the image;
- write into scratch (tmpfs), which is removed with the container;
- print up to the output limit to each stream, and print anything it likes;
- exit with any status. A status of 137 is reported as `OutOfMemory`, so a target can make a kill look like a memory
  limit;
- attempt to exploit the kernel, the container runtime or the Colima VM. The boundary between the target and the host
  is that stack.

It **cannot**, as far as the arguments and the runner's supervision establish:
- open a network connection (no network namespace beyond `lo`);
- write to the snapshot, the inputs or the image's root filesystem;
- gain capabilities, or switch to root inside the container;
- read host environment variables or host paths other than the mounts it was given;
- keep running past the timeout, or keep output past the limit: the runner kills it and removes the container;
- leave a container behind that the runner can detect. A cleanup it cannot confirm is an error, not a silent success.

## Limits

- **Not verified against a daemon here.** The default suite tests argument construction, refusals, decoding and
  supervision against a stand-in CLI. The Docker-dependent tests in `tests/docker.rs` run only when the daemon answers
  and `HYPERTRIAL_RUNNER_TEST_IMAGE` names a local digest-pinned image. Without them, the isolation properties above are
  established by the arguments and the Docker documentation, not by observing a container.
- **Kernel and runtime escape is out of scope.** The crate trusts the default seccomp profile, the cgroup and namespace
  implementation, and the Colima VM. The runner adds no protection beyond the flags it sets.
- **Exit status 137 is ambiguous.** Docker reports no out-of-memory flag to the client under `--rm`, so 137 is read as
  SIGKILL that the runner did not send, which is usually the memory limit. A target can exit 137 itself.
- **Exit status 125 to 127 may be Docker's, not the command's.** They are returned as `Exited`; a caller that needs to
  tell them apart must read stderr.
- **Tmpfs memory is expected to count against the memory limit** under the Linux memory controller. The scratch size
  is a separate cap on the tmpfs itself. Not verified against a daemon.
- **The scratch tmpfs is executable.** A target can write and run a binary there. The root filesystem and the snapshot
  are not writable, so a binary must be in scratch or in the image.
- **The snapshot is a live host directory.** The runner resolves its path once and checks it is a directory. The host
  can change it during a run, and a target sees the change. Callers must not put secrets in a snapshot or inputs
  directory: the target can read all of it.
- **Submounts are not checked.** Whether a mount inside the snapshot inherits the read-only flag is not verified here.
  Snapshots are expected to be plain directories.
- **The snapshot must be readable by UID 65534.** Files the host does not make world-readable are unreadable inside.
- **Logs are not kept.** `--log-driver none` means `docker logs` shows nothing. The captured output is the only record.
- **Timeouts are wall-clock**, from the start of the `docker run` client, so they include Docker's own start-up. Supervision
  polls every 10 ms. Duration is measured for the record and drives nothing else.
- **The `docker` client inherits the host environment**, so `DOCKER_HOST` and `DOCKER_CONFIG` apply to the CLI, though
  never to the container. The runner does not clear them.
- **Output is capped per stream**, and output past the cap stops the run. The log digest covers the captured bytes,
  which are every byte when nothing was truncated.
- **Waiting for output after a kill** assumes the CLI does not hand its pipes to a child process. The runner does not
  check this.
- **Images.** A locally built image has no repository digest until it is pushed, so it is referenced by its `sha256:`
  image ID. The Python image is built from `images/python/Dockerfile`; see below.

## Images

`images/python/Dockerfile` is a minimal Python 3.14 image for waiting-queue (its `.python-version` says 3.14). The base is
the Debian slim digest v1 pins; uv is the release v1 pins by SHA-256; uv installs Python 3.14. The Python patch version
is not pinned beyond the 3.14 series.

Build it only when the base is already local, because the build downloads uv's Python from GitHub:

```sh
docker image inspect debian:trixie-slim@sha256:8aa5a7bf5a1955bddbe7d74fcdd0b91ab30e74362a8b73af672b0481b35b44a0 >/dev/null
docker build --platform linux/arm64 -t hypertrial-runner-python:3.14 engine/crates/runner/images/python
docker image inspect --format '{{.Id}}' hypertrial-runner-python:3.14   # prints sha256:<id>, the runner's image reference
```

The first command fails if the base is not local, and the build then stops rather than downloading it. This change does
not run the build. It is unbuilt and unverified.

## Verification

- Default suite (no Docker): `cargo test --locked -p hypertrial-runner`. Unit tests cover the argument list, refusals,
  decoding of recorded outcomes and the fake. `tests/fake_docker.rs` runs the supervision against a shell-script stand-in
  for the CLI, covering exit, timeout, output limit, stdin, cleanup and the error mappings.
- Docker tests: `tests/docker.rs`. Each prints `SKIPPED` with its reason and returns when the daemon is down or
  `HYPERTRIAL_RUNNER_TEST_IMAGE` is unset. A skip verifies nothing.
- Flags: each flag in `docker_run_args` exists in the local `docker run --help` (Docker CLI 29.9.3).
