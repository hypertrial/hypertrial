//! The Docker CLI arguments for one run. Every isolation flag is set in [`create_args`], which is the single place to
//! review. The container is created, staged and started; it is never run with `--rm`, so its state can be read after
//! the command ends.
//!
//! The snapshot and the inputs are never host directories. Each is a Docker-managed volume in the runner VM, filled by
//! copy through a helper container that is never started, then mounted read-only into the target. Docker refuses a copy
//! into a container whose root filesystem is read-only, so the copy cannot go into the target itself.

use crate::request::{RunRequest, SCRATCH_PATH};
use std::hash::{BuildHasher, Hasher, RandomState};
use std::sync::atomic::{AtomicU64, Ordering};

/// The label every container and volume the runner creates carries. The startup sweep finds leftovers by it.
pub(crate) const LABEL: &str = "org.hypertrial.runner";
/// The label naming the process that created the object. The sweep removes an object whose process is gone.
pub(crate) const OWNER_LABEL: &str = "org.hypertrial.runner.owner";
/// The user the target runs as: the conventional `nobody`, never root.
pub(crate) const CONTAINER_USER: &str = "65534:65534";

/// The names of everything one run creates: the target, the helper that carries the copy, and the volumes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Names {
    pub(crate) container: String,
    pub(crate) stage: String,
    pub(crate) snapshot_volume: String,
    pub(crate) inputs_volume: Option<String>,
}

impl Names {
    /// The names derived from `base`. The inputs volume exists only when the request has inputs.
    pub(crate) fn new(base: &str, has_inputs: bool) -> Self {
        Self {
            container: base.to_owned(),
            stage: format!("{base}-stage"),
            snapshot_volume: format!("{base}-snapshot"),
            inputs_volume: has_inputs.then(|| format!("{base}-inputs")),
        }
    }

    /// The volumes this run created or may have created.
    pub(crate) fn volumes(&self) -> Vec<&str> {
        let mut volumes = vec![self.snapshot_volume.as_str()];
        if let Some(inputs) = &self.inputs_volume {
            volumes.push(inputs);
        }
        volumes
    }
}

/// The `docker volume create` arguments. Each volume carries the runner label and its creator's process id.
pub(crate) fn volume_create_args(name: &str, owner_pid: u32) -> Vec<String> {
    let mut args = vec!["volume".to_owned(), "create".to_owned()];
    push_pair(&mut args, "--label", format!("{LABEL}=1"));
    push_pair(&mut args, "--label", format!("{OWNER_LABEL}={owner_pid}"));
    args.push(name.to_owned());
    args
}

/// The `docker volume rm` arguments, forced.
pub(crate) fn volume_remove_args(name: &str) -> Vec<String> {
    vec![
        "volume".to_owned(),
        "rm".to_owned(),
        "--force".to_owned(),
        name.to_owned(),
    ]
}

/// The arguments that list a volume by exact name. The listing is empty once the volume is gone.
pub(crate) fn volume_listed_args(name: &str) -> Vec<String> {
    vec![
        "volume".to_owned(),
        "ls".to_owned(),
        "--quiet".to_owned(),
        "--filter".to_owned(),
        format!("name=^{name}$"),
    ]
}

/// The arguments that list the runner's volumes.
pub(crate) fn volume_labelled_args() -> Vec<String> {
    vec![
        "volume".to_owned(),
        "ls".to_owned(),
        "--quiet".to_owned(),
        "--filter".to_owned(),
        format!("label={LABEL}"),
    ]
}

/// The arguments that read a volume's owner label.
pub(crate) fn volume_owner_args(name: &str) -> Vec<String> {
    vec![
        "volume".to_owned(),
        "inspect".to_owned(),
        "--format".to_owned(),
        format!("{{{{index .Labels \"{OWNER_LABEL}\"}}}}"),
        name.to_owned(),
    ]
}

/// The `docker create` arguments for the helper container. It is never started; its only job is to hold the volumes
/// while the archive is copied in. The copy is refused for a read-only root filesystem, so the helper is not read-only.
pub(crate) fn stage_create_args(
    request: &RunRequest,
    names: &Names,
    owner_pid: u32,
) -> Vec<String> {
    let mut args: Vec<String> = [
        "create",
        "--pull",
        "never",
        "--network",
        "none",
        "--entrypoint",
        "",
    ]
    .into_iter()
    .map(str::to_owned)
    .collect();
    push_labels(&mut args, owner_pid);
    push_pair(&mut args, "--name", names.stage.clone());
    push_pair(
        &mut args,
        "--mount",
        volume_mount(&names.snapshot_volume, "/snapshot", false),
    );
    if let Some(inputs) = &names.inputs_volume {
        push_pair(&mut args, "--mount", volume_mount(inputs, "/inputs", false));
    }
    args.push(request.image().to_string());
    args.push("true".to_owned());
    args
}

/// The `docker create` arguments for the target. The snapshot and inputs are read-only volumes; the root filesystem is
/// read-only; the only writable place is the scratch tmpfs. The image's entrypoint is cleared, so `argv` is the whole
/// command. Nothing from the host is passed in: the environment is the runner's `HOME` and `TMPDIR` and the allowlisted
/// variables, with nothing inherited.
pub(crate) fn create_args(request: &RunRequest, names: &Names, owner_pid: u32) -> Vec<String> {
    let limits = request.limits();
    let mut args: Vec<String> = [
        "create",
        "--interactive",
        "--pull",
        "never",
        "--network",
        "none",
        "--read-only",
        "--cap-drop",
        "ALL",
        "--security-opt",
        "no-new-privileges",
        "--user",
        CONTAINER_USER,
        "--log-driver",
        "none",
        "--no-healthcheck",
        "--ulimit",
        "core=0",
    ]
    .into_iter()
    .map(str::to_owned)
    .collect();
    push_pair(&mut args, "--name", names.container.clone());
    push_labels(&mut args, owner_pid);
    push_pair(&mut args, "--cpus", limits.cpus().to_string());
    push_pair(&mut args, "--memory", format!("{}m", limits.memory_mib()));
    // Equal swap and memory limits leave no swap, so the memory limit is the whole allowance.
    push_pair(
        &mut args,
        "--memory-swap",
        format!("{}m", limits.memory_mib()),
    );
    push_pair(&mut args, "--pids-limit", limits.pids().to_string());
    push_pair(
        &mut args,
        "--tmpfs",
        format!(
            "{SCRATCH_PATH}:rw,exec,nosuid,nodev,size={}m,mode=1777",
            limits.scratch_mib()
        ),
    );
    push_pair(
        &mut args,
        "--mount",
        volume_mount(&names.snapshot_volume, "/snapshot", true),
    );
    if let Some(inputs) = &names.inputs_volume {
        push_pair(&mut args, "--mount", volume_mount(inputs, "/inputs", true));
    }
    push_pair(&mut args, "--env", format!("HOME={SCRATCH_PATH}"));
    push_pair(&mut args, "--env", format!("TMPDIR={SCRATCH_PATH}"));
    for (key, value) in request.env() {
        push_pair(&mut args, "--env", format!("{key}={value}"));
    }
    push_pair(&mut args, "--workdir", request.workdir().to_owned());
    push_pair(&mut args, "--entrypoint", String::new());
    args.push(request.image().to_string());
    args.extend(request.argv().iter().cloned());
    args
}

/// The `docker start` arguments: attach to the output and keep standard input open, as v1 does.
pub(crate) fn start_args(name: &str) -> Vec<String> {
    vec![
        "start".to_owned(),
        "--attach".to_owned(),
        "--interactive".to_owned(),
        name.to_owned(),
    ]
}

/// The arguments that read a container's state as JSON.
pub(crate) fn state_args(name: &str) -> Vec<String> {
    vec![
        "container".to_owned(),
        "inspect".to_owned(),
        "--format".to_owned(),
        "{{json .State}}".to_owned(),
        name.to_owned(),
    ]
}

/// The `docker rm -f` arguments for a container.
pub(crate) fn container_remove_args(name: &str) -> Vec<String> {
    vec!["rm".to_owned(), "--force".to_owned(), name.to_owned()]
}

/// The arguments that list a container by exact name, stopped or not. The listing is empty once it is gone.
pub(crate) fn container_listed_args(name: &str) -> Vec<String> {
    vec![
        "ps".to_owned(),
        "--all".to_owned(),
        "--quiet".to_owned(),
        "--filter".to_owned(),
        format!("name=^{name}$"),
    ]
}

/// The arguments that list the runner's containers as `name owner-pid`. Names, not ids, so removal can confirm by name.
pub(crate) fn container_labelled_args() -> Vec<String> {
    vec![
        "ps".to_owned(),
        "--all".to_owned(),
        "--filter".to_owned(),
        format!("label={LABEL}"),
        "--format".to_owned(),
        format!("{{{{.Names}}}} {{{{.Label \"{OWNER_LABEL}\"}}}}"),
    ]
}

/// A unique base name for one run. Two hashes are seeded from the operating system, and the process id and a counter
/// make names from one process differ.
pub(crate) fn unique_name() -> String {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let sequence = COUNTER.fetch_add(1, Ordering::Relaxed);
    let mut hasher = RandomState::new().build_hasher();
    hasher.write_u32(std::process::id());
    hasher.write_u64(sequence);
    format!("hypertrial-run-{:016x}", hasher.finish())
}

/// A `--mount` value for a named volume at `target`, read-only when asked.
fn volume_mount(source: &str, target: &str, read_only: bool) -> String {
    // volume-nocopy: the image's content at the target is never copied in, so the volume holds exactly what was staged.
    let mut value = format!("type=volume,source={source},target={target},volume-nocopy");
    if read_only {
        value.push_str(",readonly");
    }
    value
}

fn push_labels(args: &mut Vec<String>, owner_pid: u32) {
    push_pair(args, "--label", format!("{LABEL}=1"));
    push_pair(args, "--label", format!("{OWNER_LABEL}={owner_pid}"));
}

fn push_pair(args: &mut Vec<String>, flag: &str, value: String) {
    args.push(flag.to_owned());
    args.push(value);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::request::Limits;
    use std::collections::HashSet;
    use std::path::PathBuf;
    use std::time::Duration;

    const HEX: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

    fn request() -> RunRequest {
        let snapshot: PathBuf =
            std::fs::canonicalize(std::env::temp_dir()).expect("temp dir exists");
        RunRequest::new(
            &format!("docker.io/library/python@sha256:{HEX}"),
            vec![
                "python3".to_owned(),
                "-I".to_owned(),
                "-c".to_owned(),
                "print(1)".to_owned(),
            ],
            snapshot,
        )
        .expect("valid request")
    }

    fn names() -> Names {
        Names::new("hypertrial-run-test", false)
    }

    /// The value that follows `flag`, for every occurrence.
    fn values(args: &[String], flag: &str) -> Vec<String> {
        args.windows(2)
            .filter(|pair| pair[0] == flag)
            .map(|pair| pair[1].clone())
            .collect()
    }

    fn has_flag(args: &[String], flag: &str) -> bool {
        args.iter().any(|arg| arg == flag)
    }

    #[test]
    fn the_default_create_has_every_isolation_flag() {
        let args = create_args(&request(), &names(), 4242);
        assert_eq!(args[0], "create");
        assert_eq!(values(&args, "--name"), ["hypertrial-run-test"]);
        assert_eq!(values(&args, "--network"), ["none"]);
        assert!(has_flag(&args, "--read-only"));
        assert_eq!(values(&args, "--cap-drop"), ["ALL"]);
        assert_eq!(values(&args, "--security-opt"), ["no-new-privileges"]);
        assert_eq!(values(&args, "--user"), [CONTAINER_USER]);
        assert_eq!(values(&args, "--pull"), ["never"]);
        assert_eq!(values(&args, "--entrypoint"), [""]);
        assert!(has_flag(&args, "--no-healthcheck"));
        assert_eq!(values(&args, "--log-driver"), ["none"]);
        assert_eq!(values(&args, "--ulimit"), ["core=0"]);
        assert!(
            !has_flag(&args, "--rm"),
            "the container must survive its command for state inspection"
        );
    }

    #[test]
    fn the_create_is_never_privileged_and_takes_no_host_namespaces_devices_or_bind_mounts() {
        let args = create_args(&request(), &names(), 1);
        for flag in [
            "--privileged",
            "--cap-add",
            "--device",
            "--pid",
            "--ipc",
            "--uts",
            "--userns",
            "--network-alias",
            "--env-file",
            "--volume",
            "-v",
            "--volumes-from",
            "--add-host",
            "--gpus",
            "--runtime",
        ] {
            assert!(!has_flag(&args, flag), "{flag} must not appear");
        }
        assert!(
            !args.iter().any(|arg| arg == "host"),
            "no host namespace may be named"
        );
        assert!(
            values(&args, "--mount")
                .iter()
                .all(|mount| mount.starts_with("type=volume,"))
        );
    }

    #[test]
    fn the_snapshot_is_a_read_only_volume_and_the_only_writable_mount_is_scratch() {
        let args = create_args(&request(), &names(), 1);
        assert_eq!(
            values(&args, "--mount"),
            [
                "type=volume,source=hypertrial-run-test-snapshot,target=/snapshot,volume-nocopy,readonly"
            ]
        );
        assert_eq!(
            values(&args, "--tmpfs"),
            ["/scratch:rw,exec,nosuid,nodev,size=256m,mode=1777"]
        );
    }

    #[test]
    fn the_inputs_are_a_second_read_only_volume_when_given() {
        let names = Names::new("hypertrial-run-test", true);
        let args = create_args(&request(), &names, 1);
        assert_eq!(
            values(&args, "--mount"),
            [
                "type=volume,source=hypertrial-run-test-snapshot,target=/snapshot,volume-nocopy,readonly",
                "type=volume,source=hypertrial-run-test-inputs,target=/inputs,volume-nocopy,readonly",
            ]
        );
    }

    #[test]
    fn the_helper_holds_the_volumes_writable_and_is_never_read_only() {
        let names = Names::new("hypertrial-run-test", true);
        let args = stage_create_args(&request(), &names, 7);
        assert_eq!(values(&args, "--name"), ["hypertrial-run-test-stage"]);
        assert!(
            !has_flag(&args, "--read-only"),
            "docker cp refuses a read-only root filesystem"
        );
        assert_eq!(
            values(&args, "--mount"),
            [
                "type=volume,source=hypertrial-run-test-snapshot,target=/snapshot,volume-nocopy",
                "type=volume,source=hypertrial-run-test-inputs,target=/inputs,volume-nocopy",
            ]
        );
        assert_eq!(values(&args, "--entrypoint"), [""]);
        assert_eq!(args.last().map(String::as_str), Some("true"));
    }

    #[test]
    fn no_host_environment_reaches_the_container() {
        let args = create_args(&request(), &names(), 1);
        let env = values(&args, "--env");
        assert_eq!(env, ["HOME=/scratch", "TMPDIR=/scratch"]);
        assert!(env.iter().all(|entry| entry.contains('=')));
        assert!(!args.iter().any(|arg| arg == "-e"));
    }

    #[test]
    fn an_allowlisted_variable_is_passed_as_key_and_value() {
        let request = request().with_env("TZ", "UTC").expect("TZ is allowlisted");
        let args = create_args(&request, &names(), 1);
        assert_eq!(
            values(&args, "--env"),
            ["HOME=/scratch", "TMPDIR=/scratch", "TZ=UTC"]
        );
    }

    #[test]
    fn the_image_is_pinned_by_digest_and_argv_follows_it_unchanged() {
        let args = create_args(&request(), &names(), 1);
        let image_position = args
            .iter()
            .position(|arg| arg == &format!("docker.io/library/python@sha256:{HEX}"))
            .expect("image argument present");
        assert_eq!(
            &args[image_position + 1..],
            ["python3", "-I", "-c", "print(1)"]
        );
    }

    #[test]
    fn every_container_and_volume_is_labelled_with_the_runner_and_its_owner() {
        let args = create_args(&request(), &names(), 4242);
        assert_eq!(
            values(&args, "--label"),
            [format!("{LABEL}=1"), format!("{OWNER_LABEL}=4242")]
        );
        let stage = stage_create_args(&request(), &names(), 4242);
        assert_eq!(
            values(&stage, "--label"),
            [format!("{LABEL}=1"), format!("{OWNER_LABEL}=4242")]
        );
        let volume = volume_create_args("v", 4242);
        assert_eq!(
            values(&volume, "--label"),
            [format!("{LABEL}=1"), format!("{OWNER_LABEL}=4242")]
        );
        assert_eq!(volume.last().map(String::as_str), Some("v"));
    }

    #[test]
    fn every_limit_reaches_its_flag() {
        let limits =
            Limits::new(Duration::from_secs(30), 512, 2, 64, 128, 4096).expect("valid limits");
        let args = create_args(&request().with_limits(limits), &names(), 1);
        assert_eq!(values(&args, "--memory"), ["512m"]);
        assert_eq!(values(&args, "--memory-swap"), ["512m"]);
        assert_eq!(values(&args, "--cpus"), ["2"]);
        assert_eq!(values(&args, "--pids-limit"), ["64"]);
        assert_eq!(
            values(&args, "--tmpfs"),
            ["/scratch:rw,exec,nosuid,nodev,size=128m,mode=1777"]
        );
    }

    #[test]
    fn the_start_state_and_removal_commands_name_their_object() {
        assert_eq!(start_args("c"), ["start", "--attach", "--interactive", "c"]);
        assert_eq!(
            state_args("c"),
            ["container", "inspect", "--format", "{{json .State}}", "c"]
        );
        assert_eq!(container_remove_args("c"), ["rm", "--force", "c"]);
        assert_eq!(volume_remove_args("v"), ["volume", "rm", "--force", "v"]);
        assert_eq!(volume_listed_args("v")[4], "name=^v$");
        assert_eq!(container_listed_args("c")[4], "name=^c$");
    }

    #[test]
    fn names_derive_from_the_base_and_the_inputs_volume_is_optional() {
        let without = Names::new("b", false);
        assert_eq!(without.volumes(), ["b-snapshot"]);
        let with = Names::new("b", true);
        assert_eq!(with.volumes(), ["b-snapshot", "b-inputs"]);
        assert_eq!(with.stage, "b-stage");
    }

    #[test]
    fn container_names_are_unique_and_valid() {
        let names: HashSet<String> = (0..1000).map(|_| unique_name()).collect();
        assert_eq!(names.len(), 1000);
        for name in &names {
            assert!(name.starts_with("hypertrial-run-"));
            assert!(name.len() <= 63 - "-snapshot".len());
            assert!(name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-'));
        }
    }
}
