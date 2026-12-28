# hypertrial-runner

The Docker runner of the v2 engine. It runs one command inside a container against a target snapshot and reports what
the command did. It is the only way the engine executes anything from a target. The brief is `docs/v2-prototype.md`;
the phase table is in `docs/v2-plan.md`. v1 runs checks the same way (`src/hypertrial/worker_docker.py`, `colima.py`);
this crate follows v1's model and differs where noted below.

The crate drives the Docker CLI of the runner VM: the Colima profile `hypertrial-runner` and its Docker context
`colima-hypertrial-runner`, the same profile v1 uses. It never uses the ambient Docker context, never pulls an image,
never starts the VM or a daemon, and never writes a record. Only Colima is accepted: a host whose context is not this
profile's socket, such as a plain Docker Desktop, is refused by the VM check. The schema is unstable until the schema
freeze in `docs/v2-plan.md`.

## API

- `Runner` (trait): `availability()`, `image_present(&ImageRef)`, `run(&RunRequest)`.
- `DockerRunner::new()`: `docker` and `colima` are looked up only in `/opt/homebrew/bin`, `/usr/local/bin`, `/usr/bin` and
  `/Applications/Docker.app/Contents/Resources/bin` (Docker Desktop's CLI), in that order, and never on `PATH`. A program
  in none of them is `Unavailable::CliNotFound`. `DockerRunner::with_binaries(docker, colima)` takes absolute paths; a relative one is refused at its
  first use. `with_cancel(CancelHandle)` ties the runner's runs to a handle.
- `CancelHandle`: `new()`, `cancel()`, `is_cancelled()`. Cancelling is sticky.
- `RunRequest::new(image, argv, snapshot)`, then `with_inputs`, `with_stdin`, `with_env`, `with_workdir`, `with_limits`.
  Every setter validates its value, so a `RunRequest` that exists is one the runner accepts.
- `Limits::new(timeout, memory_mib, cpus, pids, scratch_mib, output_bytes)`, with a `Default` of 300 s, 1024 MiB, 1 CPU,
  256 processes, 256 MiB of scratch and 1 MiB of output per stream. The timeout counts from the start command, the same
  clock as `duration`. Time queued at the run gate, and time spent staging, creating and removing, is not counted, so a
  run that times out has `duration` at least its timeout. Under load a run can wait at the gate for longer than its
  timeout; that wait does not shorten the timeout.
- `RunResult`: `outcome`, `image_id` (the image that ran), `stdout`/`stderr` with truncation flags, `duration`, `log_digest`.
- `Outcome`: `Exited { code }`, `TimedOut`, `OutOfMemory`, `OutputLimitExceeded`.
- `RunError`: `Request`, `RunnerUnavailable`, `ImageMissing`, `ImageRefused`, `NeverStarted { step, detail }` (the target
  never ran), `Undetermined` (no trustworthy result), `Cancelled`, and `CleanupFailed { container, detail, verdict }`.
  `CleanupFailed` means something the run created may still exist. `verdict` carries the run's result when it had one,
  so a valid result is never lost to a cleanup failure. When the verdict was an error, its text is in `detail`.
  Later runs are refused until the leftover is confirmed gone.
- `Unavailable`: `CliNotFound`, `CliFailed`, `DaemonUnreachable`, `VmNotRunning`, `VmMismatch`, `HostMounts`,
  `EngineUnsuitable`, each with a reason.
- `log_digest(stdout, stdout_truncated, stderr, stderr_truncated)`: per stream, stdout then stderr, the stream's length
  as eight big-endian bytes, its bytes, then one byte that is 1 when truncated and 0 when not.
- `FakeRunner` (with `with_cancel`) and `DockerRunner::with_program(path)` exist only with the `fake` cargo feature.
  `with_program` skips the VM check; production builds cannot.
- `MAX_CONCURRENT_RUNS` (1), `RUNNER_CONTEXT`, `RUNNER_PROFILE`, `RUNNER_START_COMMAND`.

Container paths are fixed: the snapshot at `/snapshot` and the inputs at `/inputs` (both read-only volumes), and the
scratch tmpfs at `/scratch` (writable, and the default working directory, `HOME` and `TMPDIR`).

## The VM

Before every run, `availability()` checks the VM as v1 does:

- the profile exists and is `Running` (`colima list --json`);
- its CPUs and memory are at least the pins (8 CPUs, 16 GiB). They are floors: more is accepted. The disk is not pinned;
- the Docker context's endpoint is the VM's own socket (`colima status --json`, both canonicalized);
- the VM shares no host directory: `findmnt` inside the VM is classified. Only system filesystems, a container's own
  overlay under `/var/lib/docker`, and container network namespaces are accepted; a host share is refused, and an empty
  table is `unknown`, which is also refused;
- the engine is `linux/arm64` and can enforce memory, CPU and process limits (`docker info`). A daemon that cannot is
  refused, not warned about.

The VM is started by hand with v1's command (`RUNNER_START_COMMAND`):

```text
colima start hypertrial-runner --runtime docker --vm-type vz --arch aarch64 \
  --cpu 8 --memory 16 --disk 60 --mount none --port-forwarder none --activate=false
```

`--mount none` is what makes the VM share no host directory. `--activate=false` keeps the user's current Docker context.

## How a run works

1. The run slot is taken (`MAX_CONCURRENT_RUNS`, a per-process gate that a cancel interrupts). Nothing touches the VM
   while a run waits. The runner then tries to lock the shared `~/.hypertrial/docker-config` directory for the duration of the run. A competing process using the same directory gets an unavailable result.
2. Any cleanup left by an earlier run is retried. A leftover that is still present refuses the run.
3. The VM is checked, the image must be present locally, `linux/arm64`, and must not declare `VOLUME`s. The runner never
   pulls.
4. Before each launch, the runner inspects and removes leftovers of earlier processes: containers and volumes that carry the runner label and
   whose creating process is gone. A process counts as gone only when the kernel answers "no such process".
5. The snapshot and inputs are planned as USTAR, with every entry owned by root and never writable. Symbolic links,
   special files and non-UTF-8 names are refused. The plan is capped at 256 MiB of archive and 50 000 entries; it is
   checked before anything is created.
6. Each volume is created, after a check that no volume of that name exists. A never-started helper container holds the
   volumes, and the archive is streamed into it with `docker cp`. A file that changes size after planning fails the copy.
7. The target is created with `--read-only`, the volumes mounted `readonly` with `volume-nocopy`, and the scratch tmpfs. A
   watch of the daemon's `kill`, `stop` and `die` events for the target starts before it. The target is started with
   `start --attach --interactive`, and standard input is delivered on that connection.
8. When the target stops, the watch is consulted (see "Outside stops" below). The target's state is read.
9. The target, the helper and every volume this run created are removed by name, each confirmed by listing. Every removal
   is attempted before the first failure is reported. A volume that already existed is never touched.
10. The verdict is decided from the state (`result::decide`). A cleanup failure is returned with the verdict.

The target is never run with `--rm`, so its state is still there to read. Every container and volume carries
`org.hypertrial.runner=1` and `org.hypertrial.runner.owner=<pid>`.

## Outside stops

A kill or stop that the runner did not issue is not an exit status. The daemon reports each `kill` and `stop` as an
event, and the runner records any such event that arrives before it has issued its own stop. Such a run is
`Undetermined`, even when the target exits 0 after a SIGTERM it trapped. The runner's own kills are flagged before they
are sent. The watch replays from the moment before it starts, so a kill right after the start is not missed.

A target that sends itself a signal produces no kill or stop event, so its exit status is reported as its own. The kernel
does not let a container's PID 1 be killed by a signal it sends itself. Live: `sh -c 'kill -9 $$; echo after=$?'` prints
`after=0` and is `Exited { 0 }`, because the shell is PID 1. A child that is not PID 1 is killed by SIGKILL, and its parent
reads 137. Live: `sh -c "sh -c 'kill -9 \$\$'; echo child=\$?"` prints `child=137`. A plain `exit 137` is
`Exited { 137 }`. A 137 is never `OutOfMemory`; only the daemon's `OOMKilled` is. Both observations are pinned by the live
test `a_self_kill_is_the_kernel_answer_for_pid_one_and_137_for_a_child`.

A resource limit hit inside the target is the target's own failure. When `--pids-limit` makes a fork fail (`Cannot fork`),
the target's shell exits with the target's own code, and the run is `Exited { code }`. The runner does not map that to a
runner error or to `OutOfMemory`; only the daemon's `OOMKilled` is `OutOfMemory`.

## The default `create` arguments

Built by `create_args` in `src/args.rs`. The fixed part is:

```
create --interactive --pull never --network none --read-only --cap-drop ALL
--security-opt no-new-privileges --user 65534:65534 --log-driver none --no-healthcheck
--ulimit core=0 --name <name> --label org.hypertrial.runner=1 --label org.hypertrial.runner.owner=<pid>
--cpus 1 --memory 1024m --memory-swap 1024m --pids-limit 256
--tmpfs /scratch:rw,exec,nosuid,nodev,size=256m,mode=1777
--mount type=volume,source=<name>-snapshot,target=/snapshot,volume-nocopy,readonly
--env HOME=/scratch --env TMPDIR=/scratch [--env KEY=VALUE ...] --workdir /scratch --entrypoint ""
<image> <argv...>
```

There is no `--privileged`, no `--cap-add`, no device, no host namespace, no bind mount and no `-v`.

## Guarantees and the evidence for each

The live column is from `tests/docker.rs`, run against the runner VM (engine 29.5.2, linux/aarch64). Each live test is
`#[ignore]`d and fails rather than skips when its preconditions are missing.

- **No network.** `--network none`. Live: only `lo` exists.
- **Read-only root.** `--read-only`. Live: a write to `/etc` fails.
- **Snapshot and inputs read-only to the target.** Volumes mounted `readonly`, filled as root. Live: the file is
  `0 444`, and writes to `/snapshot` and `/inputs` fail.
- **Non-root, no capabilities, no new privileges.** Live: uid `65534`, `CapEff` zero, `NoNewPrivs` 1.
- **Environment is the allowlist.** Live: `env` shows only `HOME`, `TMPDIR`, `TZ`, `PATH`, `HOSTNAME` and the image's
  own declared variables.
- **Process limit.** Live: with `--pids-limit 32`, a background-process loop stopped at 31 starts with `Cannot fork`.
- **Memory limit.** Live: an allocation loop under 64 MiB is `OutOfMemory` (`OOMKilled` is true).
- **Timeout.** Live: `sleep 120` under a 2 s timeout is `TimedOut` in under a minute, and no container remains.
- **Output limit.** Live: `head -c 5000000` under 1000 bytes is `OutputLimitExceeded`, with exactly 1000 bytes.
- **Standard input.** Live: `cat` returns the bytes given with `with_stdin`.
- **Inputs.** Live: `/inputs` is read-only and root-owned.
- **Runner errors are not target exits.** Live: a missing `argv[0]` is `NeverStarted { step: "start" }`; a create the
  daemon refuses (64 CPUs on an 8-CPU VM) is `NeverStarted { step: "create" }`.
- **Outside stops.** Live: an external `kill` of a running target, and an external `stop` of a target that traps SIGTERM
  and exits 0, are both `Undetermined`.
- **Volumes refused, images not pulled.** Live: an image declaring `VOLUME` is `ImageRefused`; an unknown image is
  `ImageMissing`.
- **Startup sweep.** Live: a dead owner's container and volume are removed, a live owner's are kept, and the objects of
  an engine process killed mid-run (SIGKILL) are removed by the next runner.
- **No leftovers.** Live: after every run, containers and volumes filtered by the label are empty.

Covered by the fake-CLI tests (`tests/fake_docker.rs`), not live: a failed volume removal keeps the verdict, attempts
every removal and refuses the next run; a volume whose name already exists is refused without being removed; a
`docker cp` that fails or a create that is refused is `NeverStarted`; the sweep's choice between live and dead owners.
The VM check and the mount classification are unit-tested with fixtures in `src/colima.rs`.

## Threat model

The target is hostile: its snapshot files and the command it is given can be anything.

It **can**:
- run arbitrary code inside the container, against the snapshot, inputs and image it can read;
- use CPU, memory, processes and scratch up to the limits, and no more;
- read everything in the snapshot, the inputs and the image;
- write into scratch (tmpfs), which is removed with the container;
- print up to the output limit to each stream, and print anything it likes;
- exit with any status, or signal itself. Its own signals are its own exit (see "Outside stops").

It **cannot**, by design:
- reach a network, gain capabilities, escalate privileges, or write to the root filesystem, the snapshot or the inputs;
- see the host environment, the host's Docker configuration, or any host directory;
- make the runner report a runner error as its own exit, or an outside stop as its own exit.

## Limits and constants

- `MAX_CONCURRENT_RUNS = 1`: a process-local gate queues threads. An exclusive directory lock also serializes launches across processes sharing the same Docker configuration directory.
- `MAX_STAGED_BYTES = 256 MiB` (the whole archive, headers included) and `MAX_STAGED_ENTRIES = 50 000`. Both are checked
  before any object is created.
- `CONTROL_TIMEOUT = 30 s`; `STAGE_TIMEOUT = 120 s` for the copy; `DIE_WAIT = 10 s` for the daemon to report a death;
  `EVENTS_GRACE = 120 s`, beyond the run's timeout, after which the events watch ends by itself; `CLEANUP_ATTEMPTS = 5`
  removals, 200 ms apart.
- Limit ranges: timeout 1 s to 24 h; memory 6 to 65536 MiB; CPUs 1 to 64; processes 1 to 65536; scratch 1 to 65536 MiB;
  output 1 B to 1 GiB. A CPU count above the VM's 8 is refused by the daemon at create.
- Every launch checks labelled containers and volumes under the lock. A live or uncertain owner, incomplete listing or unconfirmed removal prevents dispatch. A reused process ID can keep an orphan in place until that process exits.

## Deviations from v1

- **The snapshot is delivered through a volume, not into the target.** The daemon refuses `docker cp` into a container
  whose root filesystem is read-only, so the copy goes into a helper's volume and the target mounts it `readonly`. v1
  streams its tree into a writable tmpfs at `/work`, so the target can write to its snapshot; this runner does not.
- **Owner-labelled, pre-launch cleanup** is added. v1 relies on `--rm`.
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
`HYPERTRIAL_RUNNER_DOCKER` names the Docker CLI for the tests that take it, and is needed for the leftover checks. Those
tests use `with_binaries`. `the_default_constructor_finds_the_cli_and_runs_a_command` uses `DockerRunner::new()` and needs
no path, because the default lookup covers Docker Desktop's CLI.

```text
HYPERTRIAL_RUNNER_DOCKER=<absolute path of the Docker CLI> \
HYPERTRIAL_RUNNER_TEST_IMAGE=sha256:<id of hypertrial-runner-python:3.14> \
HYPERTRIAL_RUNNER_VOLUME_TEST_IMAGE=sha256:<id of an image that declares VOLUME /data> \
  cargo test --locked -p hypertrial-runner --test docker -- --ignored --test-threads=1
```

`HYPERTRIAL_RUNNER_COLIMA` names Colima when it is not at `/opt/homebrew/bin/colima`. The volume-declaring image is any
local image built `FROM` the runner image with a `VOLUME` line. The engine-killed test runs the same test binary as a
child process, so it needs no extra setup.
