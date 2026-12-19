//! The result of a run: how it ended and what it wrote, as facts the runner observed. The runner does not judge the
//! output, and it does not decide what a result means.

use crate::error::RunError;
use hypertrial_contracts::Digest;
use std::io::{ErrorKind, Read};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

/// How a run ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Outcome {
    /// The command ended by itself with this exit status, as `docker run` reported it. Docker's own failures also
    /// use codes such as 125, so a caller that needs the difference must read the stderr.
    Exited {
        /// The exit status.
        code: i32,
    },
    /// The wall-clock timeout passed. The container was killed and removed.
    TimedOut,
    /// The process exited with status 137, which is SIGKILL, and the runner did not stop it. Docker reports no
    /// out-of-memory flag to the client under `--rm`, so this is inferred from the status. A target can exit 137
    /// itself, and it is then reported the same way.
    OutOfMemory,
    /// Stdout or stderr passed the output limit. The container was killed and removed.
    OutputLimitExceeded,
}

/// One finished run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunResult {
    /// How the run ended.
    pub outcome: Outcome,
    /// The captured standard output: every byte, or the first `output_bytes` if it was truncated.
    pub stdout: Vec<u8>,
    /// Whether standard output was truncated at the limit.
    pub stdout_truncated: bool,
    /// The captured standard error, with the same rule as stdout.
    pub stderr: Vec<u8>,
    /// Whether standard error was truncated at the limit.
    pub stderr_truncated: bool,
    /// Wall-clock time from the start of the run to the end of supervision, before removal.
    pub duration: Duration,
    /// The digest of the captured log, as [`log_digest`] defines it.
    pub log_digest: Digest,
}

/// The digest of a run's log: the captured stdout and then the captured stderr, each preceded by its length as a
/// big-endian `u64`, so the two streams cannot be confused with one another.
///
/// Without truncation the log is every byte each stream wrote. A truncated stream is the bytes up to the limit, and
/// the result's outcome is then [`Outcome::OutputLimitExceeded`].
pub fn log_digest(stdout: &[u8], stderr: &[u8]) -> Digest {
    let mut framed = Vec::with_capacity(16 + stdout.len() + stderr.len());
    for stream in [stdout, stderr] {
        framed.extend_from_slice(
            &u64::try_from(stream.len())
                .unwrap_or(u64::MAX)
                .to_be_bytes(),
        );
        framed.extend_from_slice(stream);
    }
    Digest::of_bytes(&framed)
}

/// What was read from one output stream.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(crate) struct Capture {
    pub(crate) bytes: Vec<u8>,
    pub(crate) truncated: bool,
}

/// Reads `reader` to its end, keeping at most `limit` bytes. Past the limit it keeps reading and discarding, so the
/// writer does not block, and it sets `overflow`. A read error ends the capture without marking it truncated.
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
            Err(_) => break,
        }
    }
    capture
}

/// Turns the facts observed for one run into a result. It is pure, so the decoding rules are tested with recorded
/// outcomes.
///
/// Precedence: a timeout wins; then truncated output, which stopped the run whatever its status; then the exit status.
/// A missing status without a timeout or truncation means the client ended by a signal the runner did not send, which
/// is an error rather than a result.
pub(crate) fn classify(
    exit_code: Option<i32>,
    timed_out: bool,
    stdout: Capture,
    stderr: Capture,
    duration: Duration,
) -> Result<RunResult, RunError> {
    let outcome = if timed_out {
        Outcome::TimedOut
    } else if stdout.truncated || stderr.truncated {
        Outcome::OutputLimitExceeded
    } else {
        match exit_code {
            Some(137) => Outcome::OutOfMemory,
            Some(code) => Outcome::Exited { code },
            None => {
                return Err(RunError::ClientFailed {
                    detail: "the docker client ended by a signal the runner did not send"
                        .to_owned(),
                });
            }
        }
    };
    let log_digest = log_digest(&stdout.bytes, &stderr.bytes);
    Ok(RunResult {
        outcome,
        stdout: stdout.bytes,
        stdout_truncated: stdout.truncated,
        stderr: stderr.bytes,
        stderr_truncated: stderr.truncated,
        duration,
        log_digest,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    fn capture(bytes: &[u8], truncated: bool) -> Capture {
        Capture {
            bytes: bytes.to_vec(),
            truncated,
        }
    }

    fn decode(
        exit: Option<i32>,
        timed_out: bool,
        out: Capture,
        err: Capture,
    ) -> Result<RunResult, RunError> {
        classify(exit, timed_out, out, err, Duration::from_millis(5))
    }

    #[test]
    fn a_zero_exit_is_reported_with_its_output() {
        let result = decode(
            Some(0),
            false,
            capture(b"hello\n", false),
            capture(b"warn\n", false),
        )
        .expect("recorded exit decodes");
        assert_eq!(result.outcome, Outcome::Exited { code: 0 });
        assert_eq!(result.stdout, b"hello\n");
        assert_eq!(result.stderr, b"warn\n");
        assert!(!result.stdout_truncated && !result.stderr_truncated);
        assert_eq!(result.duration, Duration::from_millis(5));
    }

    #[test]
    fn a_nonzero_exit_keeps_its_code() {
        let result = decode(Some(3), false, Capture::default(), capture(b"boom", false))
            .expect("recorded exit decodes");
        assert_eq!(result.outcome, Outcome::Exited { code: 3 });
    }

    #[test]
    fn status_137_is_out_of_memory_when_the_runner_did_not_stop_the_run() {
        let result = decode(Some(137), false, Capture::default(), Capture::default())
            .expect("recorded exit decodes");
        assert_eq!(result.outcome, Outcome::OutOfMemory);
    }

    #[test]
    fn a_timeout_wins_over_any_status_and_keeps_the_partial_output() {
        let result = decode(
            Some(137),
            true,
            capture(b"partial", false),
            Capture::default(),
        )
        .expect("timeout decodes");
        assert_eq!(result.outcome, Outcome::TimedOut);
        assert_eq!(result.stdout, b"partial");
    }

    #[test]
    fn truncated_output_is_an_output_limit_whatever_the_status() {
        let result = decode(Some(0), false, capture(b"0123", true), Capture::default())
            .expect("truncated output decodes");
        assert_eq!(result.outcome, Outcome::OutputLimitExceeded);
        assert!(result.stdout_truncated);
        assert!(!result.stderr_truncated);

        let killed = decode(None, false, Capture::default(), capture(b"xy", true))
            .expect("truncated output decodes without a status");
        assert_eq!(killed.outcome, Outcome::OutputLimitExceeded);
        assert!(killed.stderr_truncated);
    }

    #[test]
    fn a_status_missing_without_a_stop_is_a_client_failure() {
        let error = decode(None, false, Capture::default(), Capture::default())
            .expect_err("a signalled client is an error");
        assert!(matches!(error, RunError::ClientFailed { .. }));
    }

    #[test]
    fn a_timeout_without_a_status_is_still_a_timeout() {
        let result = decode(None, true, Capture::default(), Capture::default())
            .expect("timeout decodes without a status");
        assert_eq!(result.outcome, Outcome::TimedOut);
    }

    #[test]
    fn the_log_digest_is_the_framed_digest_of_the_captured_streams() {
        // SHA-256 of the big-endian length 3, "abc", then the length 2, "de", computed independently with hashlib.
        let digest = log_digest(b"abc", b"de");
        assert_eq!(
            digest.to_string(),
            "542dbde108d713862eb9fca4d218c5114b595a63cd5ab001a30055760a2ba7cc"
        );
        assert_ne!(log_digest(b"abc", b""), log_digest(b"", b"abc"));
        assert_ne!(log_digest(b"ab", b"c"), log_digest(b"a", b"bc"));
    }

    #[test]
    fn drain_keeps_exactly_the_limit_without_flagging_it() {
        let flag = AtomicBool::new(false);
        let captured = drain(Cursor::new(vec![7_u8; 10]), 10, &flag);
        assert_eq!(captured.bytes.len(), 10);
        assert!(!captured.truncated);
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
}
