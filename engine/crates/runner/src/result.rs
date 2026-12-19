//! The result of a run: how the target's command ended and what it wrote, as facts the runner observed. The runner does
//! not judge the output, and it does not decide what a result means.
//!
//! The outcome comes from the container's own state, read after the command ended and before the container is
//! removed. A run reports an [`Outcome`] only when the target's own process ran and exited, or was stopped by the
//! runner for a limit. Everything else is a [`RunError`].

use crate::error::RunError;
use hypertrial_contracts::Digest;
use serde_json::Value;
use std::io::{ErrorKind, Read};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

/// How the target's command ended. Every variant means the command ran.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Outcome {
    /// The command exited on its own with this status. A status of 137 is reported here unless the kernel recorded an
    /// out-of-memory kill.
    Exited {
        /// The exit status of the command.
        code: i32,
    },
    /// The wall-clock timeout passed. The runner killed the container.
    TimedOut,
    /// The kernel killed the command for exceeding its memory limit (the container's `OOMKilled` state).
    OutOfMemory,
    /// Stdout or stderr passed the output limit. The runner killed the container.
    OutputLimitExceeded,
}

/// One finished run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunResult {
    /// How the command ended.
    pub outcome: Outcome,
    /// The ID of the image that ran, `sha256:<hex>`, as the daemon reported it when the run started.
    pub image_id: String,
    /// The captured standard output: every byte, or the first `output_bytes` if it was truncated.
    pub stdout: Vec<u8>,
    /// Whether standard output was truncated at the limit.
    pub stdout_truncated: bool,
    /// The captured standard error, with the same rule as stdout.
    pub stderr: Vec<u8>,
    /// Whether standard error was truncated at the limit.
    pub stderr_truncated: bool,
    /// Wall-clock time from the start of the start command to the end of supervision. It excludes creation, staging
    /// and removal.
    pub duration: Duration,
    /// The digest of the captured log, as [`log_digest`] defines it.
    pub log_digest: Digest,
}

/// The digest of a run's log. It covers stdout, then stderr. Each stream is its length as a big-endian `u64`, then its
/// captured bytes, then one byte: `1` if the stream was truncated at the limit, `0` if not.
///
/// The digest does not depend on the outcome. Two runs with the same captured bytes and truncation flags have the same
/// digest, whatever their outcomes.
pub fn log_digest(
    stdout: &[u8],
    stdout_truncated: bool,
    stderr: &[u8],
    stderr_truncated: bool,
) -> Digest {
    let mut framed = Vec::with_capacity(18 + stdout.len() + stderr.len());
    for (stream, truncated) in [(stdout, stdout_truncated), (stderr, stderr_truncated)] {
        framed.extend_from_slice(
            &u64::try_from(stream.len())
                .unwrap_or(u64::MAX)
                .to_be_bytes(),
        );
        framed.extend_from_slice(stream);
        framed.push(u8::from(truncated));
    }
    Digest::of_bytes(&framed)
}

/// The container's state as the daemon reports it after the command ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ContainerState {
    /// `created`, `running`, `exited`, and the other daemon statuses.
    pub(crate) status: String,
    /// The command's exit status, valid once the status is `exited`.
    pub(crate) exit_code: i64,
    /// Whether the kernel killed the command for its memory limit.
    pub(crate) oom_killed: bool,
    /// The runtime's or the daemon's error, empty when none.
    pub(crate) error: String,
}

impl ContainerState {
    /// Reads `docker container inspect --format '{{json .State}}'` output.
    pub(crate) fn parse(json: &[u8]) -> Option<Self> {
        let value: Value = serde_json::from_slice(json).ok()?;
        Some(Self {
            status: value.get("Status")?.as_str()?.to_owned(),
            exit_code: value.get("ExitCode")?.as_i64()?,
            oom_killed: value.get("OOMKilled")?.as_bool()?,
            error: value.get("Error")?.as_str()?.to_owned(),
        })
    }
}

/// What was read from one output stream.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(crate) struct Capture {
    pub(crate) bytes: Vec<u8>,
    pub(crate) truncated: bool,
    /// A read error ended the capture early. The bytes are then incomplete.
    pub(crate) read_error: Option<String>,
}

/// Reads `reader` to its end, keeping at most `limit` bytes. Past the limit it keeps reading and discarding, so the
/// writer does not block, and it sets `overflow`. A read error other than an interruption ends the capture and is
/// recorded in it.
pub(crate) fn drain(mut reader: impl Read, limit: usize, overflow: &AtomicBool) -> Capture {
    let mut capture = Capture::default();
    let mut seen: usize = 0;
    let mut chunk = [0_u8; 8192];
    loop {
        match reader.read(&mut chunk) {
            Ok(0) => break,
            Ok(read) => {
                seen = seen.saturating_add(read);
                let room = limit.saturating_sub(capture.bytes.len());
                capture.bytes.extend_from_slice(&chunk[..read.min(room)]);
                if seen > limit {
                    capture.truncated = true;
                    overflow.store(true, Ordering::Relaxed);
                }
            }
            Err(error) if error.kind() == ErrorKind::Interrupted => {}
            Err(error) => {
                capture.read_error = Some(error.to_string());
                break;
            }
        }
    }
    capture
}

/// The facts observed for one run, after the start command ended and before removal.
pub(crate) struct Facts {
    pub(crate) image_id: String,
    pub(crate) timed_out: bool,
    pub(crate) cancelled: bool,
    /// A kill or stop of the container that the runner did not issue, seen in the daemon's events during the run.
    pub(crate) external_stop: bool,
    pub(crate) stdout: Capture,
    pub(crate) stderr: Capture,
    /// `None` when the state could not be read.
    pub(crate) state: Option<ContainerState>,
    pub(crate) duration: Duration,
}

/// Decides the result of one run from its facts. Pure, so every rule is tested with recorded facts.
///
/// In order: a cancel is an error; an unreadable stream is an error, since its log is incomplete; a timeout is an
/// outcome; truncated output is an outcome, since the runner stopped the run for it; then the container state decides.
/// An out-of-memory kill is `OutOfMemory`. A runtime error or a container that never reached `exited` means the
/// command never ran. A container that reached `exited` reports its own status, 137 included.
pub(crate) fn decide(facts: Facts) -> Result<RunResult, RunError> {
    if facts.cancelled {
        return Err(RunError::Cancelled);
    }
    for capture in [&facts.stdout, &facts.stderr] {
        if let Some(reason) = &capture.read_error {
            return Err(RunError::Undetermined {
                detail: format!("output could not be read: {reason}"),
            });
        }
    }
    if facts.external_stop {
        return Err(RunError::Undetermined {
            detail: "the container was killed or stopped by something other than the runner"
                .to_owned(),
        });
    }
    let outcome = if facts.timed_out {
        Outcome::TimedOut
    } else if facts.stdout.truncated || facts.stderr.truncated {
        Outcome::OutputLimitExceeded
    } else {
        let Some(state) = facts.state.as_ref() else {
            return Err(RunError::Undetermined {
                detail: "the container state could not be read after the command ended".to_owned(),
            });
        };
        if state.oom_killed {
            Outcome::OutOfMemory
        } else if state.status == "created" {
            let detail = if state.error.is_empty() {
                "the container was created but never started".to_owned()
            } else {
                state.error.clone()
            };
            return Err(RunError::NeverStarted {
                step: "start",
                detail,
            });
        } else if state.status == "exited" {
            // A runtime error on an exited container means the command's exit status cannot be trusted as its own.
            if !state.error.is_empty() {
                return Err(RunError::Undetermined {
                    detail: format!("the container exited with a runtime error: {}", state.error),
                });
            }
            let code = i32::try_from(state.exit_code).map_err(|_| RunError::Undetermined {
                detail: format!("exit status {} is out of range", state.exit_code),
            })?;
            Outcome::Exited { code }
        } else {
            return Err(RunError::Undetermined {
                detail: format!(
                    "the container is {} after the start command ended, so the client was detached",
                    state.status
                ),
            });
        }
    };
    let log_digest = log_digest(
        &facts.stdout.bytes,
        facts.stdout.truncated,
        &facts.stderr.bytes,
        facts.stderr.truncated,
    );
    Ok(RunResult {
        outcome,
        image_id: facts.image_id,
        stdout: facts.stdout.bytes,
        stdout_truncated: facts.stdout.truncated,
        stderr: facts.stderr.bytes,
        stderr_truncated: facts.stderr.truncated,
        duration: facts.duration,
        log_digest,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    const IMAGE: &str = "sha256:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

    fn capture(bytes: &[u8], truncated: bool) -> Capture {
        Capture {
            bytes: bytes.to_vec(),
            truncated,
            read_error: None,
        }
    }

    fn state(status: &str, exit_code: i64, oom_killed: bool, error: &str) -> ContainerState {
        ContainerState {
            status: status.to_owned(),
            exit_code,
            oom_killed,
            error: error.to_owned(),
        }
    }

    fn facts(state: Option<ContainerState>, out: Capture, err: Capture) -> Facts {
        Facts {
            image_id: IMAGE.to_owned(),
            timed_out: false,
            cancelled: false,
            external_stop: false,
            stdout: out,
            stderr: err,
            state,
            duration: Duration::from_millis(5),
        }
    }

    #[test]
    fn a_finished_command_reports_its_status_and_output() {
        let result = decide(facts(
            Some(state("exited", 0, false, "")),
            capture(b"hello\n", false),
            capture(b"warn\n", false),
        ))
        .expect("recorded exit decodes");
        assert_eq!(result.outcome, Outcome::Exited { code: 0 });
        assert_eq!(result.stdout, b"hello\n");
        assert_eq!(result.stderr, b"warn\n");
        assert_eq!(result.image_id, IMAGE);
        assert_eq!(result.duration, Duration::from_millis(5));
    }

    #[test]
    fn a_nonzero_status_is_the_targets_own_exit() {
        let result = decide(facts(
            Some(state("exited", 3, false, "")),
            Capture::default(),
            Capture::default(),
        ))
        .expect("recorded exit decodes");
        assert_eq!(result.outcome, Outcome::Exited { code: 3 });
    }

    #[test]
    fn a_plain_137_is_an_exit_not_out_of_memory() {
        let result = decide(facts(
            Some(state("exited", 137, false, "")),
            Capture::default(),
            Capture::default(),
        ))
        .expect("recorded exit decodes");
        assert_eq!(result.outcome, Outcome::Exited { code: 137 });
    }

    #[test]
    fn oom_killed_is_out_of_memory() {
        let result = decide(facts(
            Some(state("exited", 137, true, "")),
            Capture::default(),
            Capture::default(),
        ))
        .expect("recorded OOM decodes");
        assert_eq!(result.outcome, Outcome::OutOfMemory);
    }

    #[test]
    fn a_runtime_error_is_never_started_not_an_exit() {
        let error = decide(facts(
            Some(state(
                "created",
                127,
                false,
                "exec: \"/no/such\": no such file or directory",
            )),
            Capture::default(),
            Capture::default(),
        ))
        .expect_err("a runtime error is not an exit");
        assert!(
            matches!(error, RunError::NeverStarted { step: "start", .. }),
            "{error:?}"
        );
    }

    #[test]
    fn a_created_container_that_never_started_is_never_started() {
        let error = decide(facts(
            Some(state("created", 0, false, "")),
            Capture::default(),
            Capture::default(),
        ))
        .expect_err("never started");
        assert!(matches!(error, RunError::NeverStarted { .. }));
    }

    #[test]
    fn a_container_still_running_after_the_client_ended_is_undetermined() {
        let error = decide(facts(
            Some(state("running", 0, false, "")),
            Capture::default(),
            Capture::default(),
        ))
        .expect_err("detached client");
        assert!(matches!(error, RunError::Undetermined { .. }));
    }

    #[test]
    fn an_unreadable_state_is_undetermined() {
        let error =
            decide(facts(None, Capture::default(), Capture::default())).expect_err("no state");
        assert!(matches!(error, RunError::Undetermined { .. }));
    }

    #[test]
    fn a_timeout_wins_over_any_state_and_keeps_partial_output() {
        let mut f = facts(
            Some(state("exited", 137, true, "")),
            capture(b"partial", false),
            Capture::default(),
        );
        f.timed_out = true;
        let result = decide(f).expect("timeout decodes");
        assert_eq!(result.outcome, Outcome::TimedOut);
        assert_eq!(result.stdout, b"partial");
    }

    #[test]
    fn truncated_output_is_an_output_limit_whatever_the_state() {
        let result = decide(facts(
            Some(state("exited", 0, false, "")),
            capture(b"0123", true),
            Capture::default(),
        ))
        .expect("truncated output decodes");
        assert_eq!(result.outcome, Outcome::OutputLimitExceeded);
        assert!(result.stdout_truncated);
        assert!(!result.stderr_truncated);
    }

    #[test]
    fn a_cancel_is_an_error() {
        let mut f = facts(
            Some(state("exited", 0, false, "")),
            Capture::default(),
            Capture::default(),
        );
        f.cancelled = true;
        assert_eq!(decide(f), Err(RunError::Cancelled));
    }

    #[test]
    fn an_external_kill_or_stop_is_undetermined_even_when_the_exit_looks_clean() {
        let mut f = facts(
            Some(state("exited", 0, false, "")),
            Capture::default(),
            Capture::default(),
        );
        f.external_stop = true;
        assert!(matches!(decide(f), Err(RunError::Undetermined { .. })));
    }

    #[test]
    fn an_exited_container_with_a_runtime_error_is_undetermined_not_an_exit() {
        let error = decide(facts(
            Some(state("exited", 0, false, "runc: cannot apply seccomp")),
            Capture::default(),
            Capture::default(),
        ))
        .expect_err("a runtime error on an exit is not the target's exit");
        assert!(matches!(error, RunError::Undetermined { .. }), "{error:?}");
    }

    #[test]
    fn an_unreadable_stream_is_undetermined_even_when_the_state_is_good() {
        let mut err = capture(b"x", false);
        err.read_error = Some("broken pipe".to_owned());
        let error = decide(facts(
            Some(state("exited", 0, false, "")),
            Capture::default(),
            err,
        ))
        .expect_err("incomplete log");
        assert!(matches!(error, RunError::Undetermined { .. }));
    }

    #[test]
    fn the_log_digest_matches_the_recorded_vector() {
        // SHA-256 of: u64be(3) "abc" 0x00, then u64be(2) "de" 0x01. Computed independently with hashlib.
        let digest = log_digest(b"abc", false, b"de", true);
        assert_eq!(
            digest.to_string(),
            "3b5d6797fde32f85ebed7c9cfdfb3b3711078a0ca69ea70af283a9578b3a9540"
        );
    }

    #[test]
    fn the_log_digest_covers_truncation_flags_and_stream_boundaries() {
        assert_ne!(
            log_digest(b"x", false, b"", false),
            log_digest(b"x", true, b"", false)
        );
        assert_ne!(
            log_digest(b"ab", false, b"c", false),
            log_digest(b"a", false, b"bc", false)
        );
        assert_ne!(
            log_digest(b"abc", false, b"", false),
            log_digest(b"", false, b"abc", false)
        );
    }

    #[test]
    fn container_state_parses_the_daemon_fields() {
        let json =
            br#"{"Status":"exited","Running":false,"ExitCode":137,"OOMKilled":true,"Error":""}"#;
        assert_eq!(
            ContainerState::parse(json),
            Some(state("exited", 137, true, ""))
        );
        assert_eq!(ContainerState::parse(b"not json"), None);
        assert_eq!(ContainerState::parse(br#"{"Status":"exited"}"#), None);
    }

    #[test]
    fn drain_keeps_exactly_the_limit_without_flagging_it() {
        let flag = AtomicBool::new(false);
        let captured = drain(Cursor::new(vec![7_u8; 10]), 10, &flag);
        assert_eq!(captured.bytes.len(), 10);
        assert!(!captured.truncated && captured.read_error.is_none());
        assert!(!flag.load(Ordering::Relaxed));
    }

    #[test]
    fn drain_truncates_one_byte_over_the_limit_and_flags_it() {
        let flag = AtomicBool::new(false);
        let captured = drain(Cursor::new(vec![7_u8; 11]), 10, &flag);
        assert_eq!(captured.bytes.len(), 10);
        assert!(captured.truncated);
        assert!(flag.load(Ordering::Relaxed));
    }

    #[test]
    fn drain_reads_past_a_large_stream_without_keeping_it() {
        let flag = AtomicBool::new(false);
        let captured = drain(Cursor::new(vec![1_u8; 100_000]), 1000, &flag);
        assert_eq!(captured.bytes, vec![1_u8; 1000]);
        assert!(captured.truncated);
    }

    struct Failing;

    impl Read for Failing {
        fn read(&mut self, _: &mut [u8]) -> std::io::Result<usize> {
            Err(std::io::Error::other("pipe broke"))
        }
    }

    #[test]
    fn drain_surfaces_a_read_error() {
        let flag = AtomicBool::new(false);
        let captured = drain(Failing, 10, &flag);
        assert_eq!(captured.read_error.as_deref(), Some("pipe broke"));
        assert!(captured.bytes.is_empty());
    }
}
