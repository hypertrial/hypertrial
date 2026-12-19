//! The runner VM and its Docker context, checked before every run as v1 checks them (`src/hypertrial/colima.py`).
//!
//! The VM is the Colima profile `hypertrial-runner`, started with no host mounts. The check reads the VM's own mount
//! table, not its configuration file, because the configuration reports no mounts even when a host share is attached.
//! The runner never starts the VM; the start command is documented in the README.

use crate::docker::DockerRunner;
use crate::error::Unavailable;
use crate::process;
use serde_json::Value;
use std::fs;
use std::process::Command;
use std::time::Duration;

/// The Colima profile of the runner VM. v1 uses the same name, so one VM serves both.
pub const PROFILE: &str = "hypertrial-runner";
/// The Docker context of the runner VM. The runner never uses the ambient context.
pub const CONTEXT: &str = "colima-hypertrial-runner";
/// The VM's CPUs, memory and disk in GiB, as v1 pins them.
pub const VM_CPUS: u64 = 8;
/// See [`VM_CPUS`].
pub const VM_MEMORY_GIB: u64 = 16;
/// See [`VM_CPUS`].
pub const VM_DISK_GIB: u64 = 60;
/// The command that creates and starts the VM, with no host mounts and no activation of its context. It matches v1's
/// `colima.start`, and the runner does not run it.
pub const START_COMMAND: &str = "colima start hypertrial-runner --runtime docker --vm-type vz --arch aarch64 \
--cpu 8 --memory 16 --disk 60 --mount none --port-forwarder none --activate=false";

/// Lists the VM's filesystems and prints `unshared` when every mount is a system filesystem, a container's own, or
/// containerd's build overlay, and `mounted` otherwise. It is modelled on v1's probe.
pub(crate) const MOUNT_PROBE: &str = concat!(
    "out=$(findmnt -rn -o FSTYPE,TARGET) || { printf unknown; exit 0; }; bad=; ",
    "while read -r t m; do case $t in '' | autofs|binfmt_misc|bpf|cgroup2|configfs|debugfs|devpts|devtmpfs|efivarfs|ext4|fusectl|hugetlbfs|iso9660|mqueue|proc|pstore|securityfs|sysfs|tmpfs|tracefs|vfat) ;; ",
    "overlay) case $m in /var/lib/docker/* | /mnt/lima-colima-hypertrial-runner/docker/* | /tmp/containerd-mount*) ;; *) bad=1 ;; esac ;; ",
    "nsfs) case $m in /run/docker/netns/*) ;; *) bad=1 ;; esac ;; ",
    "*) bad=1 ;; esac; done <<EOF\n$out\nEOF\n",
    "if [ -n \"$bad\" ]; then printf mounted; else printf unshared; fi",
);

/// Checks the VM, its context and its mounts. Errors name what to fix.
pub(crate) fn check_vm(runner: &DockerRunner) -> Result<(), Unavailable> {
    let list = colima(&["list", "--json"], 15)?;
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
        colima(&["status", PROFILE, "--json"], 15).map_err(|_| Unavailable::VmNotRunning {
            detail: format!("the status of {PROFILE} could not be read"),
        })?;
    let detail: Value =
        serde_json::from_str(status.trim()).map_err(|_| Unavailable::VmNotRunning {
            detail: format!("the status of {PROFILE} is not JSON"),
        })?;

    let mismatch = |what: &str| Unavailable::VmMismatch {
        detail: format!("{what}; recreate the VM with the command in the README after stopping it"),
    };
    let resources = [
        ("cpu", detail.get("cpu").and_then(Value::as_u64), VM_CPUS),
        (
            "memory",
            detail.get("memory").and_then(Value::as_u64).map(gib),
            VM_MEMORY_GIB,
        ),
        (
            "disk",
            detail.get("disk").and_then(Value::as_u64).map(gib),
            VM_DISK_GIB,
        ),
    ];
    for (name, observed, pinned) in resources {
        // An unknown value is not drift, as in v1; a known one that differs is.
        if let Some(observed) = observed.filter(|value| *value != pinned) {
            return Err(mismatch(&format!(
                "{name} is {observed}, pinned at {pinned}"
            )));
        }
    }

    let socket = detail
        .get("docker_socket")
        .and_then(Value::as_str)
        .and_then(|value| value.strip_prefix("unix://"))
        .ok_or_else(|| mismatch("the VM reports no unix docker socket"))?;
    let endpoint = runner
        .docker_control(
            &[
                "context",
                "inspect",
                CONTEXT,
                "--format",
                "{{(index .Endpoints \"docker\").Host}}",
            ],
            Duration::from_secs(10),
            None,
        )
        .ok()
        .filter(|output| output.code == Some(0))
        .map(|output| String::from_utf8_lossy(&output.stdout).trim().to_owned())
        .ok_or_else(|| mismatch(&format!("the Docker context {CONTEXT} is missing")))?;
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

    let mounts = colima(
        &["--profile", PROFILE, "ssh", "--", "sh", "-c", MOUNT_PROBE],
        15,
    )
    .map(|out| out.trim().to_owned())
    .unwrap_or_default();
    match mounts.as_str() {
        "unshared" => Ok(()),
        "mounted" => Err(Unavailable::HostMounts {
            detail: format!(
                "{PROFILE} has a host directory mounted; it must start with --mount none"
            ),
        }),
        _ => Err(Unavailable::HostMounts {
            detail: format!("the mounts of {PROFILE} could not be verified"),
        }),
    }
}

/// Runs `colima` with bounded output and returns its stdout, or the reason it failed.
fn colima(args: &[&str], seconds: u64) -> Result<String, Unavailable> {
    let mut command = Command::new("colima");
    command.args(args);
    match process::control(command, Duration::from_secs(seconds), None) {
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
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            Err(Unavailable::CliNotFound {
                program: "colima".to_owned(),
            })
        }
        Err(error) => Err(Unavailable::VmNotRunning {
            detail: format!("colima could not be run: {error}"),
        }),
    }
}

/// Bytes to whole GiB, rounded to the nearest, as v1 reports resources.
fn gib(bytes: u64) -> u64 {
    (bytes + (1 << 29)) >> 30
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn memory_in_bytes_rounds_to_the_pinned_gib() {
        assert_eq!(gib(17_179_869_184), 16);
        assert_eq!(gib(64_424_509_440), 60);
    }

    #[test]
    fn the_pins_match_the_start_command() {
        assert!(START_COMMAND.contains(&format!("--cpu {VM_CPUS}")));
        assert!(START_COMMAND.contains(&format!("--memory {VM_MEMORY_GIB}")));
        assert!(START_COMMAND.contains(&format!("--disk {VM_DISK_GIB}")));
        assert!(START_COMMAND.contains("--mount none"));
        assert!(START_COMMAND.contains(PROFILE));
    }

    #[test]
    fn the_mount_probe_is_v1s_allowlist() {
        assert!(!MOUNT_PROBE.contains("virtiofs"));
        assert!(MOUNT_PROBE.contains("/var/lib/docker/*"));
        assert!(MOUNT_PROBE.contains("printf unshared"));
    }
}
