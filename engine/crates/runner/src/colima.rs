//! The runner VM and its Docker context, checked before every run as v1 checks them (`src/hypertrial/colima.py`).
//!
//! The VM is the Colima profile `hypertrial-runner`, started with no host mounts. The check reads the VM's own mount
//! table, not its configuration file, because the configuration reports no mounts even when a host share is attached.
//! The runner never starts the VM; the start command is documented in the README.
//!
//! Only Colima is accepted. A host whose Docker context is not this profile's socket, such as Docker Desktop, is refused
//! because the profile is missing or its endpoint differs.

use crate::docker::DockerRunner;
use crate::error::Unavailable;
use crate::process::{self, Feed};
use serde_json::Value;
use std::fs;
use std::io;
use std::process::Command;
use std::time::Duration;

/// The Colima profile of the runner VM. v1 uses the same name, so one VM serves both.
pub const PROFILE: &str = "hypertrial-runner";
/// The Docker context of the runner VM. The runner never uses the ambient context.
pub const CONTEXT: &str = "colima-hypertrial-runner";
/// The VM's least CPUs. The VM may have more; fewer is a mismatch with v1's pin.
pub const VM_CPUS: u64 = 8;
/// The VM's least memory in GiB. The VM may have more; less is a mismatch with v1's pin.
pub const VM_MEMORY_GIB: u64 = 16;
/// The command that creates and starts the VM, with no host mounts and no activation of its context. It matches v1's
/// `colima.start`, and the runner does not run it.
pub const START_COMMAND: &str = "colima start hypertrial-runner --runtime docker --vm-type vz --arch aarch64 \
--cpu 8 --memory 16 --disk 60 --mount none --port-forwarder none --activate=false";

/// How long a Colima command may take.
const COLIMA_TIMEOUT: Duration = Duration::from_secs(15);
/// The filesystem types that are not host shares: the system's own, which v1 accepts.
const SYSTEM_FILESYSTEMS: [&str; 16] = [
    "autofs",
    "binfmt_misc",
    "bpf",
    "cgroup2",
    "configfs",
    "debugfs",
    "devpts",
    "devtmpfs",
    "efivarfs",
    "ext4",
    "fusectl",
    "hugetlbfs",
    "mqueue",
    "proc",
    "pstore",
    "securityfs",
];
/// The further system types, read as a second group so the list stays readable.
const MORE_SYSTEM_FILESYSTEMS: [&str; 5] = ["sysfs", "tmpfs", "tracefs", "vfat", "iso9660"];

/// What the VM's mount table shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Mounts {
    /// Every mount is a system filesystem, a container's own overlay, or a container network namespace.
    Unshared,
    /// A mount that is a host share, described as `type at target`.
    Mounted(String),
    /// The table was empty or unreadable.
    Unknown,
}

/// Classifies `findmnt -rn -o FSTYPE,TARGET` output. Pure, so every rule is tested with fixtures.
pub(crate) fn classify_mounts(table: &str) -> Mounts {
    let mut seen = false;
    for line in table.lines() {
        let mut fields = line.split_whitespace();
        let (Some(fstype), Some(target)) = (fields.next(), fields.next()) else {
            continue;
        };
        seen = true;
        let allowed = SYSTEM_FILESYSTEMS.contains(&fstype)
            || MORE_SYSTEM_FILESYSTEMS.contains(&fstype)
            || match fstype {
                "overlay" => {
                    target.starts_with("/var/lib/docker/")
                        || target.starts_with("/mnt/lima-colima-hypertrial-runner/docker/")
                        || target.starts_with("/tmp/containerd-mount")
                }
                "nsfs" => target.starts_with("/run/docker/netns/"),
                _ => false,
            };
        if !allowed {
            return Mounts::Mounted(format!("{fstype} at {target}"));
        }
    }
    if seen {
        Mounts::Unshared
    } else {
        Mounts::Unknown
    }
}

/// Checks the VM, its context and its mounts. Errors name what to fix.
pub(crate) fn check_vm(runner: &DockerRunner) -> Result<(), Unavailable> {
    let list = colima(runner, &["list", "--json"])?;
    let profile = list
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .find(|value| value.get("name").and_then(Value::as_str) == Some(PROFILE));
    let Some(profile) = profile else {
        return Err(Unavailable::VmNotRunning {
            detail: format!(
                "the Colima profile {PROFILE} does not exist; create it with: {START_COMMAND}"
            ),
        });
    };
    if profile.get("status").and_then(Value::as_str) != Some("Running") {
        return Err(Unavailable::VmNotRunning {
            detail: format!(
                "the Colima profile {PROFILE} is stopped; start it with: {START_COMMAND}"
            ),
        });
    }
    let status =
        colima(runner, &["status", PROFILE, "--json"]).map_err(|_| Unavailable::VmNotRunning {
            detail: format!("the status of {PROFILE} could not be read"),
        })?;
    let detail: Value =
        serde_json::from_str(status.trim()).map_err(|_| Unavailable::VmNotRunning {
            detail: format!("the status of {PROFILE} is not JSON"),
        })?;

    let mismatch = |what: &str| Unavailable::VmMismatch {
        detail: format!("{what}; recreate the VM with the command in the README after stopping it"),
    };
    // The pins are floors: a VM with more CPUs or memory than v1 pins is accepted; fewer is refused. An unknown value
    // is not drift, as in v1.
    if let Some(cpus) = detail
        .get("cpu")
        .and_then(Value::as_u64)
        .filter(|cpus| *cpus < VM_CPUS)
    {
        return Err(mismatch(&format!(
            "it has {cpus} CPUs, below the floor of {VM_CPUS}"
        )));
    }
    if let Some(bytes) = detail
        .get("memory")
        .and_then(Value::as_u64)
        .filter(|bytes| *bytes < VM_MEMORY_GIB << 30)
    {
        return Err(mismatch(&format!(
            "it has {bytes} bytes of memory, below the floor of {VM_MEMORY_GIB} GiB"
        )));
    }

    let socket = detail
        .get("docker_socket")
        .and_then(Value::as_str)
        .and_then(|value| value.strip_prefix("unix://"))
        .ok_or_else(|| mismatch("the VM reports no unix docker socket"))?;
    // A missing CLI is reported as such. Only a CLI that runs and fails to find the context means the context is missing.
    let output = runner
        .docker_control(
            &[
                "context",
                "inspect",
                CONTEXT,
                "--format",
                "{{(index .Endpoints \"docker\").Host}}",
            ],
            Duration::from_secs(10),
            Feed::Closed,
        )
        .map_err(|error| runner.unavailable_from(&error))?;
    if output.code != Some(0) {
        return Err(mismatch(&format!(
            "the Docker context {CONTEXT} is missing"
        )));
    }
    let endpoint = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    let endpoint_socket = endpoint
        .strip_prefix("unix://")
        .ok_or_else(|| mismatch(&format!("the context {CONTEXT} is not a unix socket")))?;
    let same = match (fs::canonicalize(endpoint_socket), fs::canonicalize(socket)) {
        (Ok(a), Ok(b)) => a == b,
        _ => false,
    };
    if !same {
        return Err(mismatch(&format!(
            "the context {CONTEXT} points at {endpoint}, not the VM's socket {socket}"
        )));
    }

    let table = colima(
        runner,
        &[
            "--profile",
            PROFILE,
            "ssh",
            "--",
            "findmnt",
            "-rn",
            "-o",
            "FSTYPE,TARGET",
        ],
    )
    .map_err(|error| Unavailable::HostMounts {
        detail: format!("the mounts of {PROFILE} could not be read: {error}"),
    })?;
    match classify_mounts(&table) {
        Mounts::Unshared => Ok(()),
        Mounts::Mounted(found) => Err(Unavailable::HostMounts {
            detail: format!(
                "{PROFILE} has a host share mounted ({found}); it must start with --mount none"
            ),
        }),
        Mounts::Unknown => Err(Unavailable::HostMounts {
            detail: format!("the mounts of {PROFILE} could not be verified"),
        }),
    }
}

/// Runs the Colima binary of `runner` with bounded output and returns its stdout, or the reason it failed.
fn colima(runner: &DockerRunner, args: &[&str]) -> Result<String, Unavailable> {
    let path = runner.colima_path();
    if !path.is_absolute() {
        return Err(Unavailable::CliNotFound {
            program: "colima".to_owned(),
        });
    }
    let mut command = Command::new(path);
    command.args(args);
    match process::control(command, COLIMA_TIMEOUT, Feed::Closed) {
        Ok(output) if output.code == Some(0) => {
            Ok(String::from_utf8_lossy(&output.stdout).into_owned())
        }
        Ok(output) => Err(Unavailable::VmNotRunning {
            detail: format!(
                "colima {} failed: {}",
                args.first().copied().unwrap_or(""),
                process::first_line(&output.stderr).unwrap_or_default()
            ),
        }),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Err(Unavailable::CliNotFound {
            program: "colima".to_owned(),
        }),
        Err(error) => Err(Unavailable::VmNotRunning {
            detail: format!("colima could not be run: {error}"),
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicU64, Ordering};

    const SYSTEM_TABLE: &str = "ext4 /\nproc /proc\nsysfs /sys\ntmpfs /run\ncgroup2 /sys/fs/cgroup\n\
        overlay /var/lib/docker/overlay2/abc/merged\nnsfs /run/docker/netns/1234\n\
        ext4 /mnt/lima-colima-hypertrial-runner/docker\n";

    fn scratch(label: &str) -> PathBuf {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let dir = std::env::temp_dir().join(format!(
            "hypertrial-runner-colima-{}-{label}-{}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&dir).expect("create scratch");
        dir
    }

    /// Writes an executable script with the given body into `dir`.
    fn script(dir: &Path, name: &str, body: &str) -> PathBuf {
        let path = dir.join(name);
        fs::write(&path, format!("#!/bin/sh\n{body}\n")).expect("write script");
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).expect("chmod script");
        path
    }

    /// A fake VM: a Colima stand-in printing the given fixtures, and a Docker stand-in printing the context endpoint.
    /// `SOCKET` in `endpoint` or `status_json` stands for the socket file that exists in the scratch directory.
    struct Vm {
        docker: PathBuf,
        colima: PathBuf,
    }

    fn fake_vm(
        label: &str,
        profile_status: &str,
        status_json: &str,
        endpoint: &str,
        table: &str,
    ) -> Vm {
        let dir = scratch(label);
        let socket = dir.join("docker.sock");
        fs::write(&socket, b"").expect("socket fixture");
        let table_file = dir.join("mounts.txt");
        fs::write(&table_file, table).expect("mount fixture");
        let list = format!("echo '{{\"name\":\"{PROFILE}\",\"status\":\"{profile_status}\"}}'");
        let status = status_json.replace("SOCKET", &socket.display().to_string());
        let colima = script(
            &dir,
            "colima",
            &format!(
                "case \"$1\" in\n\
                 list) {list} ;;\n\
                 status) echo '{status}' ;;\n\
                 --profile) cat '{}' ;;\n\
                 esac",
                table_file.display()
            ),
        );
        let endpoint = endpoint.replace("SOCKET", &socket.display().to_string());
        let docker = script(&dir, "docker", &format!("echo 'unix://{endpoint}'"));
        Vm { docker, colima }
    }

    fn status(cpu: u64, memory: u64) -> String {
        format!(
            "{{\"cpu\":{cpu},\"memory\":{memory},\"disk\":64424509440,\"docker_socket\":\"unix://SOCKET\"}}"
        )
    }

    fn check(vm: &Vm) -> Result<(), Unavailable> {
        check_vm(&DockerRunner::with_binaries(&vm.docker, &vm.colima))
    }

    #[test]
    fn a_vm_with_only_system_mounts_passes() {
        let vm = fake_vm(
            "healthy",
            "Running",
            &status(8, 17_179_869_184),
            "SOCKET",
            SYSTEM_TABLE,
        );
        assert_eq!(check(&vm), Ok(()));
    }

    #[test]
    fn a_host_share_in_the_vm_is_refused() {
        let table = format!("{SYSTEM_TABLE}virtiofs /Users/someone\n");
        let vm = fake_vm(
            "shared",
            "Running",
            &status(8, 17_179_869_184),
            "SOCKET",
            &table,
        );
        assert!(
            matches!(check(&vm), Err(Unavailable::HostMounts { ref detail }) if detail.contains("virtiofs"))
        );
    }

    #[test]
    fn cpus_and_memory_below_the_floors_are_refused_and_above_them_accepted() {
        let below_cpu = fake_vm(
            "cpu",
            "Running",
            &status(4, 17_179_869_184),
            "SOCKET",
            SYSTEM_TABLE,
        );
        assert!(matches!(
            check(&below_cpu),
            Err(Unavailable::VmMismatch { .. })
        ));
        let below_memory = fake_vm(
            "mem",
            "Running",
            &status(8, 8 << 30),
            "SOCKET",
            SYSTEM_TABLE,
        );
        assert!(matches!(
            check(&below_memory),
            Err(Unavailable::VmMismatch { .. })
        ));
        let above = fake_vm(
            "above",
            "Running",
            &status(16, 32 << 30),
            "SOCKET",
            SYSTEM_TABLE,
        );
        assert_eq!(check(&above), Ok(()));
    }

    #[test]
    fn a_stopped_or_missing_profile_is_not_running() {
        let stopped = fake_vm(
            "stopped",
            "Stopped",
            &status(8, 17_179_869_184),
            "SOCKET",
            SYSTEM_TABLE,
        );
        assert!(matches!(
            check(&stopped),
            Err(Unavailable::VmNotRunning { .. })
        ));
    }

    #[test]
    fn a_context_pointing_elsewhere_is_refused() {
        let vm = fake_vm(
            "endpoint",
            "Running",
            &status(8, 17_179_869_184),
            "/nowhere/else.sock",
            SYSTEM_TABLE,
        );
        assert!(matches!(check(&vm), Err(Unavailable::VmMismatch { .. })));
    }

    #[test]
    fn a_missing_docker_cli_is_not_installed_and_is_not_reported_as_a_missing_context() {
        let vm = fake_vm(
            "docker-missing",
            "Running",
            &status(8, 17_179_869_184),
            "SOCKET",
            SYSTEM_TABLE,
        );
        let runner = DockerRunner::with_binaries("/nonexistent/docker", &vm.colima);
        assert!(matches!(
            check_vm(&runner),
            Err(Unavailable::CliNotFound { ref program }) if program == "/nonexistent/docker"
        ));
    }

    #[test]
    fn a_missing_colima_is_not_installed_and_is_never_looked_up_on_the_path() {
        let runner = DockerRunner::with_binaries("/nonexistent/docker", "colima");
        assert!(matches!(
            check_vm(&runner),
            Err(Unavailable::CliNotFound { .. })
        ));
    }

    #[test]
    fn the_mount_classifier_accepts_system_and_container_mounts() {
        assert_eq!(classify_mounts(SYSTEM_TABLE), Mounts::Unshared);
    }

    #[test]
    fn the_mount_classifier_refuses_a_host_share_and_an_overlay_outside_docker() {
        assert_eq!(
            classify_mounts("virtiofs /Users/x\n"),
            Mounts::Mounted("virtiofs at /Users/x".to_owned())
        );
        assert_eq!(
            classify_mounts("overlay /Users/x/overlay\n"),
            Mounts::Mounted("overlay at /Users/x/overlay".to_owned())
        );
        assert_eq!(
            classify_mounts("9p /mnt/host\n"),
            Mounts::Mounted("9p at /mnt/host".to_owned())
        );
    }

    #[test]
    fn an_empty_table_is_unknown_not_unshared() {
        assert_eq!(classify_mounts(""), Mounts::Unknown);
        assert_eq!(classify_mounts("\n\n"), Mounts::Unknown);
    }

    #[test]
    fn the_start_command_carries_the_pins_and_no_host_mounts() {
        assert!(START_COMMAND.contains(&format!("--cpu {VM_CPUS}")));
        assert!(START_COMMAND.contains(&format!("--memory {VM_MEMORY_GIB}")));
        assert!(START_COMMAND.contains("--mount none"));
        assert!(START_COMMAND.contains(PROFILE));
    }
}
