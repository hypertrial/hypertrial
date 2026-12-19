//! A run request: the image, the command, the snapshot and inputs, the environment and the limits. Every value is
//! checked when it is set, so a `RunRequest` that exists is one the runner accepts.

use crate::error::RequestError;
use crate::image::ImageRef;
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Where the snapshot appears inside the container. It is mounted read-only.
pub const SNAPSHOT_PATH: &str = "/snapshot";
/// Where the optional inputs directory appears inside the container. It is mounted read-only.
pub const INPUTS_PATH: &str = "/inputs";
/// Where the writable scratch tmpfs appears. It is the default working directory, and `HOME` and `TMPDIR` point at it.
pub const SCRATCH_PATH: &str = "/scratch";
/// The only environment keys a request may set. The container gets no other variables from the host.
pub const ENV_ALLOWLIST: &[&str] = &["LANG", "LC_ALL", "PATH", "TZ"];

const MIB: u64 = 1024 * 1024;
const MAX_TIMEOUT: Duration = Duration::from_secs(24 * 60 * 60);

/// Resource limits for one run. Each is enforced by Docker or by the runner's own supervision.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    timeout: Duration,
    memory_mib: u64,
    cpus: u64,
    pids: u64,
    scratch_mib: u64,
    output_bytes: u64,
}

impl Limits {
    /// Validates each limit against its range: a timeout of 1 second to 24 hours, memory of 6 to 65536 MiB, 1 to 64
    /// CPUs, 1 to 65536 processes, 1 to 65536 MiB of scratch, and 1 byte to 1 GiB of captured output per stream.
    pub fn new(
        timeout: Duration,
        memory_mib: u64,
        cpus: u64,
        pids: u64,
        scratch_mib: u64,
        output_bytes: u64,
    ) -> Result<Self, RequestError> {
        if timeout < Duration::from_secs(1) || timeout > MAX_TIMEOUT {
            return Err(RequestError::LimitOutOfRange {
                limit: "timeout_seconds",
                min: 1,
                max: MAX_TIMEOUT.as_secs(),
            });
        }
        Ok(Self {
            timeout,
            memory_mib: in_range("memory_mib", memory_mib, 6, 65_536)?,
            cpus: in_range("cpus", cpus, 1, 64)?,
            pids: in_range("pids", pids, 1, 65_536)?,
            scratch_mib: in_range("scratch_mib", scratch_mib, 1, 65_536)?,
            output_bytes: in_range("output_bytes", output_bytes, 1, 1024 * MIB)?,
        })
    }

    /// The wall-clock timeout. When it passes, the container is killed and removed.
    pub fn timeout(&self) -> Duration {
        self.timeout
    }

    /// The memory limit in MiB. Swap is disabled, so the container cannot exceed it.
    pub fn memory_mib(&self) -> u64 {
        self.memory_mib
    }

    /// The number of CPUs the container may use.
    pub fn cpus(&self) -> u64 {
        self.cpus
    }

    /// The number of processes and threads the container may create.
    pub fn pids(&self) -> u64 {
        self.pids
    }

    /// The size of the scratch tmpfs in MiB.
    pub fn scratch_mib(&self) -> u64 {
        self.scratch_mib
    }

    /// The most bytes kept from each output stream. Output beyond it stops the run.
    pub fn output_bytes(&self) -> u64 {
        self.output_bytes
    }
}

impl Default for Limits {
    /// Five minutes, 1 GiB of memory, one CPU, 256 processes, 256 MiB of scratch and 1 MiB of output per stream.
    fn default() -> Self {
        Self {
            timeout: Duration::from_secs(300),
            memory_mib: 1024,
            cpus: 1,
            pids: 256,
            scratch_mib: 256,
            output_bytes: MIB,
        }
    }
}

fn in_range(limit: &'static str, value: u64, min: u64, max: u64) -> Result<u64, RequestError> {
    if (min..=max).contains(&value) {
        Ok(value)
    } else {
        Err(RequestError::LimitOutOfRange { limit, min, max })
    }
}

/// One run: a command in a container, against a snapshot of a target.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunRequest {
    image: ImageRef,
    argv: Vec<String>,
    snapshot: PathBuf,
    inputs: Option<PathBuf>,
    stdin: Vec<u8>,
    env: Vec<(&'static str, String)>,
    workdir: String,
    limits: Limits,
}

impl RunRequest {
    /// A request to run `argv` in `image` with the directory `snapshot` mounted read-only at [`SNAPSHOT_PATH`].
    ///
    /// The image must be pinned by digest. `argv` is run as given, with no shell. The snapshot must be an absolute
    /// path to an existing directory; symbolic links are resolved once, here.
    pub fn new(
        image: &str,
        argv: Vec<String>,
        snapshot: impl AsRef<Path>,
    ) -> Result<Self, RequestError> {
        let image = ImageRef::parse(image)?;
        check_argv(&argv)?;
        let snapshot = host_directory(snapshot.as_ref(), "snapshot")?;
        Ok(Self {
            image,
            argv,
            snapshot,
            inputs: None,
            stdin: Vec::new(),
            env: Vec::new(),
            workdir: SCRATCH_PATH.to_owned(),
            limits: Limits::default(),
        })
    }

    /// Mounts `dir` read-only at [`INPUTS_PATH`], for a harness or a trace file.
    pub fn with_inputs(mut self, dir: impl AsRef<Path>) -> Result<Self, RequestError> {
        self.inputs = Some(host_directory(dir.as_ref(), "inputs")?);
        Ok(self)
    }

    /// The bytes written to the command's standard input, then closed.
    #[must_use]
    pub fn with_stdin(mut self, bytes: impl Into<Vec<u8>>) -> Self {
        self.stdin = bytes.into();
        self
    }

    /// Sets one environment variable. The key must be on [`ENV_ALLOWLIST`] and may be set once.
    pub fn with_env(mut self, key: &str, value: &str) -> Result<Self, RequestError> {
        let Some(&allowed) = ENV_ALLOWLIST.iter().find(|&&entry| entry == key) else {
            return Err(RequestError::EnvKeyNotAllowed {
                key: key.to_owned(),
            });
        };
        if self.env.iter().any(|(existing, _)| *existing == allowed) {
            return Err(RequestError::EnvKeyRepeated { key: allowed });
        }
        if value.contains('\0') {
            return Err(RequestError::EnvValueContainsNul { key: allowed });
        }
        self.env.push((allowed, value.to_owned()));
        Ok(self)
    }

    /// Sets the working directory inside the container. It must be an absolute path. The default is [`SCRATCH_PATH`].
    pub fn with_workdir(mut self, path: &str) -> Result<Self, RequestError> {
        let plain =
            path.starts_with('/') && !path.chars().any(|c| c.is_control() || c == ',' || c == '"');
        if !plain {
            return Err(RequestError::WorkdirInvalid {
                path: path.to_owned(),
            });
        }
        self.workdir = path.to_owned();
        Ok(self)
    }

    /// Replaces the limits. The default is [`Limits::default`].
    #[must_use]
    pub fn with_limits(mut self, limits: Limits) -> Self {
        self.limits = limits;
        self
    }

    /// The image to run.
    pub fn image(&self) -> &ImageRef {
        &self.image
    }

    /// The command and its arguments.
    pub fn argv(&self) -> &[String] {
        &self.argv
    }

    /// The canonical host path of the snapshot.
    pub fn snapshot(&self) -> &Path {
        &self.snapshot
    }

    /// The canonical host path of the inputs directory, if one is mounted.
    pub fn inputs(&self) -> Option<&Path> {
        self.inputs.as_deref()
    }

    /// The bytes written to standard input.
    pub fn stdin(&self) -> &[u8] {
        &self.stdin
    }

    /// The environment variables set by the request, in the order they were set.
    pub fn env(&self) -> &[(&'static str, String)] {
        &self.env
    }

    /// The working directory inside the container.
    pub fn workdir(&self) -> &str {
        &self.workdir
    }

    /// The limits.
    pub fn limits(&self) -> &Limits {
        &self.limits
    }
}

fn check_argv(argv: &[String]) -> Result<(), RequestError> {
    let Some(program) = argv.first() else {
        return Err(RequestError::EmptyArgv);
    };
    if program.is_empty() {
        return Err(RequestError::EmptyProgram);
    }
    match argv.iter().position(|argument| argument.contains('\0')) {
        Some(index) => Err(RequestError::ArgumentContainsNul { index }),
        None => Ok(()),
    }
}

/// Resolves a host directory to its canonical absolute path, refusing anything the mount syntax cannot carry.
fn host_directory(path: &Path, role: &'static str) -> Result<PathBuf, RequestError> {
    if !path.is_absolute() {
        return Err(RequestError::PathNotAbsolute { role });
    }
    let canonical = fs::canonicalize(path).map_err(|error| match error.kind() {
        ErrorKind::NotFound => RequestError::PathMissing { role },
        _ => RequestError::PathUnusable {
            role,
            reason: error.to_string(),
        },
    })?;
    if !canonical.is_dir() {
        return Err(RequestError::PathNotDirectory { role });
    }
    let mountable = canonical
        .to_str()
        .is_some_and(|text| !text.chars().any(|c| c.is_control() || c == ',' || c == '"'));
    if !mountable {
        return Err(RequestError::PathNotMountable { role });
    }
    Ok(canonical)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::env;
    use std::process;
    use std::sync::atomic::{AtomicU64, Ordering};

    const HEX: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

    fn image() -> String {
        format!("python@sha256:{HEX}")
    }

    /// A fresh directory under the system temp directory. Tests only; the runner never writes here.
    fn temp_dir(label: &str) -> PathBuf {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let dir = env::temp_dir().join(format!(
            "hypertrial-runner-unit-{}-{label}-{}",
            process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&dir).expect("create test directory");
        dir
    }

    fn argv() -> Vec<String> {
        vec!["python3".to_owned(), "-c".to_owned(), "print(1)".to_owned()]
    }

    #[test]
    fn a_valid_request_keeps_its_canonical_snapshot_and_defaults() {
        let snapshot = temp_dir("valid");
        let request = RunRequest::new(&image(), argv(), &snapshot).expect("valid request");
        assert_eq!(
            request.snapshot(),
            fs::canonicalize(&snapshot).expect("canonical").as_path()
        );
        assert_eq!(request.inputs(), None);
        assert!(request.stdin().is_empty());
        assert!(request.env().is_empty());
        assert_eq!(request.workdir(), SCRATCH_PATH);
        assert_eq!(request.limits(), &Limits::default());
    }

    #[test]
    fn refuses_a_tag_without_a_digest() {
        let snapshot = temp_dir("tag");
        let error = RunRequest::new("python:3.14-slim", argv(), &snapshot)
            .expect_err("tag must be refused");
        assert!(matches!(error, RequestError::ImageNotPinned { .. }));
    }

    #[test]
    fn refuses_a_relative_snapshot_path() {
        let error = RunRequest::new(&image(), argv(), "relative/dir")
            .expect_err("relative snapshot must be refused");
        assert_eq!(error, RequestError::PathNotAbsolute { role: "snapshot" });
    }

    #[test]
    fn refuses_a_missing_snapshot_path() {
        let missing = temp_dir("missing").join("gone");
        let error = RunRequest::new(&image(), argv(), &missing)
            .expect_err("missing snapshot must be refused");
        assert_eq!(error, RequestError::PathMissing { role: "snapshot" });
    }

    #[test]
    fn refuses_a_snapshot_that_is_a_file() {
        let dir = temp_dir("file");
        let file = dir.join("file.txt");
        fs::write(&file, b"x").expect("write test file");
        let error = RunRequest::new(&image(), argv(), &file).expect_err("file must be refused");
        assert_eq!(error, RequestError::PathNotDirectory { role: "snapshot" });
    }

    #[test]
    fn refuses_a_snapshot_path_the_mount_syntax_cannot_carry() {
        let dir = temp_dir("comma").join("a,b");
        fs::create_dir_all(&dir).expect("create comma directory");
        let error = RunRequest::new(&image(), argv(), &dir).expect_err("comma must be refused");
        assert_eq!(error, RequestError::PathNotMountable { role: "snapshot" });
    }

    #[test]
    fn refuses_an_empty_argv_and_an_empty_program() {
        let snapshot = temp_dir("argv");
        assert_eq!(
            RunRequest::new(&image(), Vec::new(), &snapshot),
            Err(RequestError::EmptyArgv)
        );
        assert_eq!(
            RunRequest::new(&image(), vec![String::new()], &snapshot),
            Err(RequestError::EmptyProgram)
        );
    }

    #[test]
    fn refuses_a_nul_in_an_argument() {
        let snapshot = temp_dir("nul");
        let error = RunRequest::new(
            &image(),
            vec!["sh".to_owned(), "a\0b".to_owned()],
            &snapshot,
        )
        .expect_err("NUL must be refused");
        assert_eq!(error, RequestError::ArgumentContainsNul { index: 1 });
    }

    #[test]
    fn refuses_an_environment_key_that_is_not_allowlisted() {
        let snapshot = temp_dir("env");
        let request = RunRequest::new(&image(), argv(), &snapshot).expect("valid request");
        for key in ["HOME", "HYPERTRIAL_SECRET", "path", "PATH=/x", ""] {
            assert!(
                matches!(
                    request.clone().with_env(key, "v"),
                    Err(RequestError::EnvKeyNotAllowed { .. })
                ),
                "{key:?} must be refused"
            );
        }
    }

    #[test]
    fn accepts_an_allowlisted_key_once() {
        let snapshot = temp_dir("env-ok");
        let request = RunRequest::new(&image(), argv(), &snapshot)
            .expect("valid request")
            .with_env("LANG", "C.UTF-8")
            .expect("LANG is allowlisted");
        assert_eq!(request.env(), &[("LANG", "C.UTF-8".to_owned())]);
        assert_eq!(
            request.clone().with_env("LANG", "C"),
            Err(RequestError::EnvKeyRepeated { key: "LANG" })
        );
    }

    #[test]
    fn refuses_a_nul_in_an_environment_value() {
        let snapshot = temp_dir("env-nul");
        let request = RunRequest::new(&image(), argv(), &snapshot).expect("valid request");
        assert_eq!(
            request.with_env("TZ", "UTC\0"),
            Err(RequestError::EnvValueContainsNul { key: "TZ" })
        );
    }

    #[test]
    fn refuses_a_relative_or_unmountable_working_directory() {
        let snapshot = temp_dir("workdir");
        let request = RunRequest::new(&image(), argv(), &snapshot).expect("valid request");
        for path in ["scratch", "", "/a,b", "/a\"b", "/a\nb"] {
            assert!(
                matches!(
                    request.clone().with_workdir(path),
                    Err(RequestError::WorkdirInvalid { .. })
                ),
                "{path:?} must be refused"
            );
        }
        assert!(request.with_workdir("/snapshot").is_ok());
    }

    #[test]
    fn refuses_inputs_that_are_missing() {
        let snapshot = temp_dir("inputs");
        let request = RunRequest::new(&image(), argv(), &snapshot).expect("valid request");
        assert_eq!(
            request.with_inputs("relative").map(|_| ()),
            Err(RequestError::PathNotAbsolute { role: "inputs" })
        );
    }

    #[test]
    fn limits_must_be_in_range() {
        let ok = Limits::new(Duration::from_secs(10), 512, 2, 64, 128, 4096);
        assert!(ok.is_ok());
        let cases = [
            Limits::new(Duration::ZERO, 512, 2, 64, 128, 4096),
            Limits::new(Duration::from_secs(90_000), 512, 2, 64, 128, 4096),
            Limits::new(Duration::from_secs(10), 5, 2, 64, 128, 4096),
            Limits::new(Duration::from_secs(10), 512, 0, 64, 128, 4096),
            Limits::new(Duration::from_secs(10), 512, 65, 64, 128, 4096),
            Limits::new(Duration::from_secs(10), 512, 2, 0, 128, 4096),
            Limits::new(Duration::from_secs(10), 512, 2, 64, 0, 4096),
            Limits::new(Duration::from_secs(10), 512, 2, 64, 128, 0),
        ];
        for case in cases {
            assert!(
                matches!(case, Err(RequestError::LimitOutOfRange { .. })),
                "{case:?}"
            );
        }
    }

    #[test]
    fn the_default_limits_pass_their_own_validation() {
        let default = Limits::default();
        let rebuilt = Limits::new(
            default.timeout(),
            default.memory_mib(),
            default.cpus(),
            default.pids(),
            default.scratch_mib(),
            default.output_bytes(),
        );
        assert_eq!(rebuilt, Ok(default));
    }
}
