//! Child processes for the runner: bounded control commands, and the output and stdin threads of a supervised client.
//!
//! Stopping a client does not stop its container, so callers remove containers by name. This module only handles the
//! client process and its pipes.

use crate::result::{Capture, drain};
use std::io::{self, Write};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

/// How often supervision checks the client, its timeout, its output and the cancel flag.
const POLL: Duration = Duration::from_millis(10);
/// The most output kept from a control command. Their output is small; this only bounds a misbehaving daemon.
pub(crate) const CONTROL_OUTPUT_LIMIT: usize = 64 * 1024;

/// The output of a command that finished.
pub(crate) struct ControlOutput {
    pub(crate) code: Option<i32>,
    pub(crate) stdout: Vec<u8>,
    pub(crate) stderr: Vec<u8>,
}

/// Why supervision stopped a client that had not exited.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Stop {
    Timeout,
    Overflow,
    Cancelled,
}

/// How a supervised client ended. `code` is `None` when it did not exit by itself: it was signalled, or stopped.
pub(crate) struct Ended {
    pub(crate) code: Option<i32>,
    pub(crate) stop: Option<Stop>,
}

/// What a client's standard input receives.
pub(crate) enum Feed {
    /// Nothing: the input is closed at once.
    Closed,
    /// These bytes, then closed.
    Bytes(Vec<u8>),
    /// The archive of a staging plan, streamed then closed. Nothing is held beyond the plan's entry list.
    Plan(crate::staging::Plan),
}

/// The threads that feed stdin and drain the two output streams of a client.
pub(crate) struct Io {
    stdin: Option<JoinHandle<io::Result<()>>>,
    stdout: Option<JoinHandle<Capture>>,
    stderr: Option<JoinHandle<Capture>>,
}

impl Io {
    /// Takes the child's pipes. The feed is written then closed. Each output stream is drained up to `limit` bytes;
    /// past it, `overflow` is set.
    pub(crate) fn start(
        child: &mut Child,
        feed: Feed,
        limit: usize,
        overflow: &Arc<AtomicBool>,
    ) -> io::Result<Self> {
        let stdin = match child.stdin.take() {
            Some(mut pipe) => Some(
                // Detached on purpose: it ends when the feed is written, or when the client closes the pipe.
                thread::Builder::new()
                    .name("runner-stdin".to_owned())
                    .spawn(move || match feed {
                        Feed::Closed => Ok(()),
                        Feed::Bytes(bytes) => pipe.write_all(&bytes),
                        Feed::Plan(plan) => plan.write_to(&mut pipe),
                    })?,
            ),
            None => None,
        };
        let stdout = child
            .stdout
            .take()
            .map(|pipe| spawn_drain(pipe, limit, overflow))
            .transpose()?;
        let stderr = child
            .stderr
            .take()
            .map(|pipe| spawn_drain(pipe, limit, overflow))
            .transpose()?;
        Ok(Self {
            stdin,
            stdout,
            stderr,
        })
    }

    /// Waits for the feed and both readers. Returns what the readers captured, and whether the feed was written in
    /// full. A reader that panicked yields an empty capture with a read error, so the caller never mistakes it for
    /// complete output.
    pub(crate) fn finish(self) -> (Capture, Capture, io::Result<()>) {
        let fed = match self.stdin {
            None => Ok(()),
            Some(handle) => handle
                .join()
                .unwrap_or_else(|_| Err(io::Error::other("the input writer stopped unexpectedly"))),
        };
        (join(self.stdout), join(self.stderr), fed)
    }
}

fn spawn_drain<R: io::Read + Send + 'static>(
    pipe: R,
    limit: usize,
    overflow: &Arc<AtomicBool>,
) -> io::Result<JoinHandle<Capture>> {
    let overflow = Arc::clone(overflow);
    thread::Builder::new()
        .name("runner-output".to_owned())
        .spawn(move || drain(pipe, limit, &overflow))
}

fn join(handle: Option<JoinHandle<Capture>>) -> Capture {
    match handle {
        None => Capture::default(),
        Some(handle) => handle.join().unwrap_or_else(|_| Capture {
            bytes: Vec::new(),
            truncated: false,
            read_error: Some("the output reader stopped unexpectedly".to_owned()),
        }),
    }
}

/// Polls the client until it exits, or until the timeout, the output overflow or a cancel stops it. A stop leaves the
/// client running; the caller ends it and removes its container.
pub(crate) fn wait_for_exit(
    child: &mut Child,
    timeout: Duration,
    overflow: &AtomicBool,
    cancel: &AtomicBool,
) -> io::Result<Ended> {
    let started = Instant::now();
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(Ended {
                code: status.code(),
                stop: None,
            });
        }
        let stop = if cancel.load(Ordering::Relaxed) {
            Some(Stop::Cancelled)
        } else if overflow.load(Ordering::Relaxed) {
            Some(Stop::Overflow)
        } else if started.elapsed() >= timeout {
            Some(Stop::Timeout)
        } else {
            None
        };
        if let Some(stop) = stop {
            return Ok(Ended {
                code: None,
                stop: Some(stop),
            });
        }
        thread::sleep(POLL);
    }
}

/// Kills a child process and reaps it. Failures are ignored, because the child may have exited already.
pub(crate) fn stop_child(child: &mut Child) {
    let _ = child.kill();
    let _ = child.wait();
}

/// Runs a command to completion with a timeout and bounded output. The feed is written to its standard input, then
/// closed. Timeouts, signals, overflow, read errors and an input that could not be delivered are errors, because the
/// output of such a command cannot be relied on.
pub(crate) fn control(
    mut command: Command,
    timeout: Duration,
    feed: Feed,
) -> io::Result<ControlOutput> {
    let piped = !matches!(feed, Feed::Closed);
    command
        .stdin(if piped { Stdio::piped() } else { Stdio::null() })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = command.spawn()?;
    let overflow = Arc::new(AtomicBool::new(false));
    let never_cancelled = AtomicBool::new(false);
    let io = match Io::start(&mut child, feed, CONTROL_OUTPUT_LIMIT, &overflow) {
        Ok(io) => io,
        Err(error) => {
            stop_child(&mut child);
            return Err(error);
        }
    };
    let ended = match wait_for_exit(&mut child, timeout, &overflow, &never_cancelled) {
        Ok(ended) => ended,
        Err(error) => {
            stop_child(&mut child);
            return Err(error);
        }
    };
    match ended.stop {
        None => {}
        Some(Stop::Timeout) => {
            stop_child(&mut child);
            let _ = io.finish();
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "the docker command did not finish in time",
            ));
        }
        Some(_) => {
            stop_child(&mut child);
            let _ = io.finish();
            return Err(io::Error::other(
                "the docker command produced too much output",
            ));
        }
    }
    let (stdout, stderr, fed) = io.finish();
    if let Err(error) = fed {
        return Err(io::Error::other(format!(
            "the input could not be delivered: {error}"
        )));
    }
    if stdout.truncated
        || stderr.truncated
        || stdout.read_error.is_some()
        || stderr.read_error.is_some()
    {
        return Err(io::Error::other(
            "the docker command's output was incomplete",
        ));
    }
    if ended.code.is_none() {
        return Err(io::Error::other("the docker command ended by a signal"));
    }
    Ok(ControlOutput {
        code: ended.code,
        stdout: stdout.bytes,
        stderr: stderr.bytes,
    })
}

/// The first non-empty line of some bytes, trimmed, for a diagnostic.
pub(crate) fn first_line(bytes: &[u8]) -> Option<String> {
    String::from_utf8_lossy(bytes)
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .map(str::to_owned)
}
