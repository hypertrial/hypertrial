//! The Anthropic credential. An API key is read from the macOS Keychain, or from an environment variable the caller
//! names. The owner's `ant` sign-in is read by running `ant`, for an access token before each attempt. Neither is read
//! from a file in the repository, or from a file under `~/.config/anthropic`. The key is held in [`ApiKey`], whose
//! `Debug` and `Display` print nothing of it. A [`Credential`] says which of the two signs a request.

use std::ffi::OsStr;
use std::fmt;
use std::io::{ErrorKind, Read};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
use std::time::{Duration, Instant};
use zeroize::{Zeroize, Zeroizing};

/// The Keychain service name v1 stores the key under.
pub const KEYCHAIN_SERVICE: &str = "org.hypertrial.anthropic";
/// The Keychain account name v1 stores the key under.
pub const KEYCHAIN_ACCOUNT: &str = "api-key";
/// The Keychain service name of the OpenAI key.
pub const OPENAI_KEYCHAIN_SERVICE: &str = "hypertrial-openai";
/// The Keychain account name of the OpenAI key.
pub const OPENAI_KEYCHAIN_ACCOUNT: &str = "openai";
/// The length the macOS prompt of `security add-generic-password -w` keeps. A longer value is cut to it, so a key of
/// exactly this length was probably cut short.
const PROMPT_KEPT: usize = 128;
const SECURITY: &str = "/usr/bin/security";
/// `security` exits with this status when the item does not exist. It is the expected answer, not a failure.
const NOT_FOUND: i32 = 44;
/// A Keychain prompt in a headless run must not hang the caller.
const KEYCHAIN_TIMEOUT: Duration = Duration::from_secs(30);
/// How long the OpenAI key's Keychain read may wait for the owner's answer to the Keychain prompt. Past it the read is
/// given up, and the caller fails with the Keychain's timeout message.
const OPENAI_KEYCHAIN_LIMIT: Duration = Duration::from_secs(120);
/// The status the Keychain gives when the item does not exist (`errSecItemNotFound`).
const ITEM_NOT_FOUND: i32 = -25300;
/// The message when the Keychain refuses, is locked or fails. Claude's read and the OpenAI read both give it.
const KEYCHAIN_FAILED: &str = "macOS Keychain access failed; unlock your login keychain";
/// `security` prints its failures to stderr, sometimes with a zero exit status.
const DIAGNOSTIC: &str = "security:";
/// The `ant` program's name on `PATH`.
const ANT: &str = "ant";
/// The `ant` arguments that print the bare access token. Without `--access-token` it prints the whole credentials
/// JSON, which is never read.
const ANT_TOKEN_ARGS: [&str; 3] = ["auth", "print-credentials", "--access-token"];
/// A sign-in command that does not answer within 30 seconds is killed, as the Keychain command is.
const ANT_TIMEOUT: Duration = Duration::from_secs(30);
/// The longest profile name `ant` is given.
const PROFILE_MAX: usize = 64;
/// How long a command has to exit once it has been stopped, before the crate stops waiting for it.
const REAP_LIMIT: Duration = Duration::from_secs(2);
/// How long the outputs of an exited command have, together, to be read. What has been read by then is used.
const OUTPUT_GRACE: Duration = Duration::from_secs(1);
/// How often a running command is checked, and how long to wait before a spawn is tried again.
const POLL: Duration = Duration::from_millis(20);
/// How many times a spawn is tried when the program file is busy.
const SPAWN_TRIES: u32 = 5;
/// The raw OS error for a busy program file (ETXTBSY, on macOS and Linux).
const TEXT_FILE_BUSY: i32 = 26;
/// The most output a credential command may write on stdout. More is a refusal, not a truncated secret.
const OUTPUT_LIMIT: usize = 64 * 1024;

/// An Anthropic API key. It is shaped like `sk-ant-` followed by 20 to 300 letters, digits, `-` or `_`.
///
/// `Debug` and `Display` print a placeholder, so the key cannot reach a log or an error through formatting. The only
/// way to read it is inside this crate, to set a request header. It is not `Clone`, so there is one copy to manage. Its
/// text is held in a buffer that is zeroed when the key is dropped.
#[derive(PartialEq, Eq)]
pub struct ApiKey(Zeroizing<String>);

impl ApiKey {
    /// Accepts `value` if it has the key shape. The value is not echoed in any error.
    pub fn new(value: &str) -> Option<Self> {
        let body = value.strip_prefix("sk-ant-")?;
        let valid = (20..=300).contains(&body.len())
            && body
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_');
        valid.then(|| Self(Zeroizing::new(value.to_owned())))
    }

    /// The key text, for the request header only.
    pub(crate) fn expose(&self) -> &str {
        self.0.as_str()
    }
}

impl fmt::Debug for ApiKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("ApiKey(<redacted>)")
    }
}

impl fmt::Display for ApiKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("<redacted>")
    }
}

/// An OpenAI API key. It is the OpenAI provider's key and no other: an Anthropic key (`sk-ant-`) is refused, and an
/// `ApiKey` cannot be given to the OpenAI provider, so neither key can be sent to the other provider. Its text is held as
/// [`ApiKey`]'s is: `Debug` and `Display` print a placeholder, it is not `Clone`, and it is zeroed when dropped.
#[derive(PartialEq, Eq)]
pub struct OpenAiKey(Zeroizing<String>);

impl OpenAiKey {
    /// Accepts `value` if it has the OpenAI key shape: `sk-`, not `sk-ant-`, 20 to 300 characters in all, of letters,
    /// digits, `-` and `_`. OpenAI does not publish this form, so the first live call checks it. The value is not echoed.
    pub fn new(value: &str) -> Option<Self> {
        let valid = value.starts_with("sk-")
            && !value.starts_with("sk-ant-")
            && (20..=300).contains(&value.len())
            && value
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_');
        valid.then(|| Self(Zeroizing::new(value.to_owned())))
    }

    /// The key text, for the request header and for scrubbing replies only.
    pub(crate) fn expose(&self) -> &str {
        self.0.as_str()
    }
}

impl fmt::Debug for OpenAiKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("OpenAiKey(<redacted>)")
    }
}

impl fmt::Display for OpenAiKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("<redacted>")
    }
}

/// An `ant` access token, for one attempt. Like [`ApiKey`], its `Debug` prints a placeholder, it is not `Clone`, and its
/// text is zeroed when it is dropped.
pub(crate) struct AccessToken(Zeroizing<String>);

impl AccessToken {
    /// The token text, for the request header and for scrubbing replies only.
    pub(crate) fn expose(&self) -> &str {
        self.0.as_str()
    }
}

impl fmt::Debug for AccessToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("AccessToken(<redacted>)")
    }
}

/// Where a secret is kept.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SecretSource {
    /// A generic password in the macOS Keychain.
    Keychain {
        /// The Keychain service name.
        service: String,
        /// The Keychain account name.
        account: String,
    },
    /// An environment variable with this name. It is read only when the caller names it.
    Environment(String),
}

impl SecretSource {
    /// The Keychain item v1 uses for the Anthropic key.
    pub fn anthropic_keychain() -> Self {
        Self::Keychain {
            service: KEYCHAIN_SERVICE.to_owned(),
            account: KEYCHAIN_ACCOUNT.to_owned(),
        }
    }

    /// The Keychain item of the OpenAI key.
    pub fn openai_keychain() -> Self {
        Self::Keychain {
            service: OPENAI_KEYCHAIN_SERVICE.to_owned(),
            account: OPENAI_KEYCHAIN_ACCOUNT.to_owned(),
        }
    }
}

impl fmt::Display for SecretSource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Keychain { service, account } => {
                write!(f, "the macOS Keychain item {service} / {account}")
            }
            Self::Environment(name) => write!(f, "the environment variable {name}"),
        }
    }
}

/// A credential could not be loaded. No variant carries the secret.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CredentialError {
    /// The secret is not set in its source.
    Missing(SecretSource),
    /// The secret is set but is not shaped like an API key.
    Malformed(SecretSource),
    /// The OpenAI key is set but is not shaped like an OpenAI key.
    OpenAiMalformed(SecretSource),
    /// The OpenAI key is exactly 128 characters, the length the macOS prompt keeps, so it was probably cut short.
    OpenAiCutShort(SecretSource),
    /// The store could not be read. The reason is a fixed phrase.
    Store(&'static str),
    /// The `ant` sign-in cannot be used. The reason is a fixed phrase.
    AntSignIn(&'static str),
    /// `ant auth print-credentials` exited unsuccessfully. `status` is its exit code, or `None` when a signal stopped it.
    AntExit {
        /// The exit code, when there was one.
        status: Option<i32>,
    },
}

impl fmt::Display for CredentialError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Missing(source) => write!(f, "no API key is set in {source}"),
            Self::Malformed(source) => write!(
                f,
                "the API key in {source} is not in the expected form (sk-ant- followed by 20 to 300 letters, digits, - or _)"
            ),
            Self::OpenAiMalformed(source) => write!(
                f,
                "the OpenAI API key in {source} is not in the expected form (sk- followed by letters, digits, - or _, 20 to 300 characters in all, and not sk-ant-)"
            ),
            Self::OpenAiCutShort(source) => write!(
                f,
                "the OpenAI API key in {source} is {PROMPT_KEPT} characters long, the length the macOS prompt keeps, so it was probably cut short; save the full key as the model README describes"
            ),
            Self::Store(reason) => write!(f, "the secret store could not be read: {reason}"),
            Self::AntSignIn(reason) => write!(f, "the ant sign-in cannot be used: {reason}"),
            Self::AntExit {
                status: Some(status),
            } => write!(
                f,
                "`ant auth print-credentials --access-token` exited with status {status}"
            ),
            Self::AntExit { status: None } => write!(
                f,
                "`ant auth print-credentials --access-token` was stopped by a signal"
            ),
        }
    }
}

impl std::error::Error for CredentialError {}

/// Reads secrets from their sources. The real store is [`SystemStore`]; tests inject their own.
pub trait SecretStore: Send + Sync {
    /// The secret at `source`, or `None` when it is not set.
    fn read(&self, source: &SecretSource) -> Result<Option<Zeroizing<String>>, CredentialError>;
}

/// The Keychain's own generic-password read of the `(service, account)` item. It answers with the item's bytes, or with
/// why it gave none. The real one is `macos_keychain_read`; unit tests inject their own.
pub(crate) type NativeRead = fn(&str, &str) -> Result<Vec<u8>, NativeFailure>;

/// Why the Keychain's own read gave no item's bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum NativeFailure {
    /// The Keychain answered with this status. Off macOS the read never gives one, so only the tests construct it there.
    #[cfg_attr(all(not(target_os = "macos"), not(test)), allow(dead_code))]
    Status(i32),
    /// There is no macOS Keychain on this system. The macOS read never gives it, so only the other systems, and the tests'
    /// fakes, construct it.
    #[cfg_attr(all(target_os = "macos", not(test)), allow(dead_code))]
    NoKeychain,
}

/// The real stores: the Anthropic key's macOS Keychain item through `security`, and environment variables. The OpenAI key's
/// item is read through the system's own interface instead, by `native`, so that the owner's answer to the prompt is given to
/// this program.
/// It is not `PartialEq`: a function pointer cannot be compared reliably.
#[derive(Debug, Clone)]
pub struct SystemStore {
    security: PathBuf,
    timeout: Duration,
    native: NativeRead,
    native_timeout: Duration,
}

impl SystemStore {
    /// The store that runs `/usr/bin/security`, and reads the OpenAI key's item through the system's own interface.
    pub fn new() -> Self {
        Self {
            security: PathBuf::from(SECURITY),
            timeout: KEYCHAIN_TIMEOUT,
            native: macos_keychain_read,
            native_timeout: OPENAI_KEYCHAIN_LIMIT,
        }
    }

    /// The store that runs `program` in place of `security`, with a short limit. Only unit tests use it. Its OpenAI
    /// reads panic, so a test that reads the OpenAI item must use `with_native` instead.
    #[cfg(test)]
    pub(crate) fn with_security_program(program: &Path, timeout: Duration) -> Self {
        Self {
            security: program.to_path_buf(),
            timeout,
            native: refusing_native,
            native_timeout: OPENAI_KEYCHAIN_LIMIT,
        }
    }

    /// The store that runs `program` in place of `security`, and `native` in place of the Keychain's own read, with
    /// `native_timeout` as the wait for it. Only unit tests use it, so no test reaches the real Keychain.
    #[cfg(test)]
    pub(crate) fn with_native(
        program: &Path,
        native: NativeRead,
        native_timeout: Duration,
    ) -> Self {
        Self {
            security: program.to_path_buf(),
            timeout: KEYCHAIN_TIMEOUT,
            native,
            native_timeout,
        }
    }

    fn keychain(
        &self,
        service: &str,
        account: &str,
    ) -> Result<Option<Zeroizing<String>>, CredentialError> {
        let ran = run_limited(
            &self.security,
            &["find-generic-password", "-s", service, "-a", account, "-w"],
            Some(DIAGNOSTIC),
            self.timeout,
        )
        .map_err(|error| match error {
            RunError::Start => CredentialError::Store("the Keychain tool could not be started"),
            RunError::Wait => CredentialError::Store("the Keychain tool did not finish"),
            RunError::TimedOut => CredentialError::Store("the Keychain did not answer in time"),
            RunError::TooLarge => CredentialError::Store("the Keychain item is too large"),
        })?;
        if ran.status.code() == Some(NOT_FOUND) {
            return Ok(None);
        }
        if !ran.status.success() || ran.marker_seen {
            return Err(CredentialError::Store(KEYCHAIN_FAILED));
        }
        let text = std::str::from_utf8(&ran.stdout)
            .map_err(|_| CredentialError::Store("the Keychain item is not text"))?;
        let value = text.trim_end_matches('\n');
        Ok((!value.is_empty()).then(|| Zeroizing::new(value.to_owned())))
    }

    /// The OpenAI key's item, through the system's own read, not `security`. The read runs on a thread, and the wait for it
    /// is given up after `native_timeout`. The thread is then left to finish, and what it returns is dropped with the
    /// channel, which zeroes it. A missing item is `None`.
    fn openai_keychain(
        &self,
        service: &str,
        account: &str,
    ) -> Result<Option<Zeroizing<String>>, CredentialError> {
        let read = self.native;
        let (service, account) = (service.to_owned(), account.to_owned());
        let (sender, answer) = mpsc::channel();
        thread::spawn(move || {
            let outcome = read(&service, &account).map(Zeroizing::new);
            // The send fails once the wait has been given up. The outcome is then dropped with it, and is zeroed.
            let _ = sender.send(outcome);
        });
        let outcome = match answer.recv_timeout(self.native_timeout) {
            Ok(outcome) => outcome,
            Err(RecvTimeoutError::Timeout) => {
                return Err(CredentialError::Store(
                    "the Keychain did not answer in time",
                ));
            }
            Err(RecvTimeoutError::Disconnected) => {
                return Err(CredentialError::Store("the Keychain did not finish"));
            }
        };
        let bytes = match outcome {
            Ok(bytes) => bytes,
            Err(NativeFailure::Status(ITEM_NOT_FOUND)) => return Ok(None),
            Err(NativeFailure::Status(_)) => return Err(CredentialError::Store(KEYCHAIN_FAILED)),
            Err(NativeFailure::NoKeychain) => {
                return Err(CredentialError::Store(
                    "the OpenAI key needs the macOS Keychain, which this system does not have",
                ));
            }
        };
        let text = std::str::from_utf8(&bytes)
            .map_err(|_| CredentialError::Store("the Keychain item is not text"))?;
        let value = text.trim_end_matches('\n');
        Ok((!value.is_empty()).then(|| Zeroizing::new(value.to_owned())))
    }
}

/// Whether a Keychain item is the OpenAI key's. Only that item is read through the system's own interface.
fn is_openai_item(service: &str, account: &str) -> bool {
    service == OPENAI_KEYCHAIN_SERVICE && account == OPENAI_KEYCHAIN_ACCOUNT
}

/// The macOS generic-password read, through the Security framework's safe functions and the default keychain search list,
/// which `security find-generic-password` also searches. It may block on the owner's answer to a prompt, so the caller runs
/// it on a thread with a limit.
#[cfg(target_os = "macos")]
fn macos_keychain_read(service: &str, account: &str) -> Result<Vec<u8>, NativeFailure> {
    security_framework::passwords::generic_password(
        security_framework::passwords::PasswordOptions::new_generic_password(service, account),
    )
    .map_err(|error| NativeFailure::Status(error.code()))
}

/// The native read that a unit test's store gets when the test does not name one. It panics, so no unit test can reach the
/// real OpenAI Keychain read by accident. The panic ends the read's thread, and the read then fails as "did not finish".
#[cfg(test)]
fn refusing_native(_service: &str, _account: &str) -> Result<Vec<u8>, NativeFailure> {
    panic!("a unit test reached the real OpenAI Keychain read")
}

/// Off macOS there is no Keychain. The read answers so, and the OpenAI key is refused with a message that says so.
#[cfg(not(target_os = "macos"))]
fn macos_keychain_read(_service: &str, _account: &str) -> Result<Vec<u8>, NativeFailure> {
    Err(NativeFailure::NoKeychain)
}

impl Default for SystemStore {
    fn default() -> Self {
        Self::new()
    }
}

impl SecretStore for SystemStore {
    fn read(&self, source: &SecretSource) -> Result<Option<Zeroizing<String>>, CredentialError> {
        match source {
            SecretSource::Keychain { service, account } if is_openai_item(service, account) => {
                self.openai_keychain(service, account)
            }
            SecretSource::Keychain { service, account } => self.keychain(service, account),
            SecretSource::Environment(name) => {
                if name.is_empty()
                    || !name
                        .bytes()
                        .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_')
                {
                    return Err(CredentialError::Store(
                        "the environment variable name is not valid",
                    ));
                }
                match std::env::var_os(name) {
                    None => Ok(None),
                    Some(value) => value
                        .into_string()
                        .map(|text| Some(Zeroizing::new(text)))
                        .map_err(|_| {
                            CredentialError::Store("the environment variable is not text")
                        }),
                }
            }
        }
    }
}

/// Why a credential command gave no usable result.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RunError {
    /// It could not be started.
    Start,
    /// Its state could not be read, or one of its output pipes failed to read inside the grace window.
    Wait,
    /// It did not exit within the limit. The direct child was killed. A grandchild that holds its output is not killed,
    /// and keeps its pipe until it exits.
    TimedOut,
    /// Its stdout passed `OUTPUT_LIMIT`.
    TooLarge,
}

/// What a credential command wrote, once it has exited.
struct Ran {
    status: ExitStatus,
    stdout: Zeroizing<Vec<u8>>,
    /// Whether the stderr marker was read, when one was watched for. It is checked over all of stderr that was read
    /// inside the grace window.
    marker_seen: bool,
}

/// Runs `program` with `args`. The command must exit within `timeout`. It stays in the engine's foreground process
/// group, so a terminal Ctrl-C reaches it. A signal sent only to the engine's pid does not.
///
/// Once it has exited, its two outputs share one `OUTPUT_GRACE` window to be read. What each reader has moved into its
/// buffer by the end of the window is used. A failed read counts only if it was reported inside the window.
///
/// Standard error goes to null unless `stderr_marker` is given. Then stderr is captured, its first `OUTPUT_LIMIT + 1`
/// bytes are kept and the rest is discarded, and the marker is looked for in all of the stderr read inside the window.
fn run_limited(
    program: &Path,
    args: &[&str],
    stderr_marker: Option<&'static str>,
    timeout: Duration,
) -> Result<Ran, RunError> {
    let mut child = spawn_retrying(
        Command::new(program)
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(if stderr_marker.is_some() {
                Stdio::piped()
            } else {
                Stdio::null()
            }),
    )
    .map_err(|_| RunError::Start)?;
    let stdout = drain_in_background(child.stdout.take(), None);
    let stderr = drain_in_background(child.stderr.take(), stderr_marker);
    let deadline = Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() < deadline => thread::sleep(POLL),
            Ok(None) => return Err(stop(&mut child, RunError::TimedOut)),
            Err(_) => return Err(stop(&mut child, RunError::Wait)),
        }
    };
    let window = Instant::now() + OUTPUT_GRACE;
    let (stdout, _) = stdout.finish(window)?;
    let (_, marker_seen) = stderr.finish(window)?;
    if stdout.len() > OUTPUT_LIMIT {
        return Err(RunError::TooLarge);
    }
    Ok(Ran {
        status,
        stdout,
        marker_seen,
    })
}

/// Spawns the command, retrying while the program file is busy. On Unix that error is transient: a fork in another thread
/// can hold a just-written program open for a moment. At most `SPAWN_TRIES` spawns are made in total.
fn spawn_retrying(command: &mut Command) -> std::io::Result<Child> {
    for _ in 1..SPAWN_TRIES {
        match command.spawn() {
            Err(error) if error.raw_os_error() == Some(TEXT_FILE_BUSY) => thread::sleep(POLL),
            other => return other,
        }
    }
    command.spawn()
}

/// Kills the direct child and reaps it, waiting at most `REAP_LIMIT` for it to go, and returns `error`. A grandchild is
/// not killed. A child still alive `REAP_LIMIT` after the kill is left unreaped, so the caller does not block on it.
fn stop(child: &mut Child, error: RunError) -> RunError {
    let _ = child.kill();
    let deadline = Instant::now() + REAP_LIMIT;
    while Instant::now() < deadline {
        if !matches!(child.try_wait(), Ok(None)) {
            break;
        }
        thread::sleep(POLL);
    }
    error
}

/// How an output pipe ended, as its reader thread reports it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PipeEnd {
    /// The pipe reached its end.
    Closed,
    /// A read failed.
    Failed,
}

/// One output of a command, read on a thread. The reader keeps at most `OUTPUT_LIMIT + 1` bytes, in a buffer allocated
/// at that size, and keeps reading past that, so the command never blocks on a full pipe.
struct Stream {
    kept: Arc<Mutex<Zeroizing<Vec<u8>>>>,
    seen: Arc<AtomicBool>,
    end: Receiver<PipeEnd>,
}

impl Stream {
    /// The bytes read so far, and whether the marker was seen, once the reader has ended or `until` has passed, whichever
    /// is first. A failed read reported by then is `Wait`, and so is a reader that ended without reporting. Bytes read
    /// after this point are not in the result. The reader keeps its buffer, which zeroes itself when its last copy is
    /// dropped, and the result is a copy of what was read.
    fn finish(self, until: Instant) -> Result<(Zeroizing<Vec<u8>>, bool), RunError> {
        let end = self
            .end
            .recv_timeout(until.saturating_duration_since(Instant::now()));
        match end {
            Ok(PipeEnd::Failed) | Err(RecvTimeoutError::Disconnected) => {
                return Err(RunError::Wait);
            }
            Ok(PipeEnd::Closed) | Err(RecvTimeoutError::Timeout) => {}
        }
        let kept = self.kept.lock().unwrap_or_else(PoisonError::into_inner);
        Ok((
            Zeroizing::new(kept.to_vec()),
            self.seen.load(Ordering::SeqCst),
        ))
    }
}

/// Reads `pipe` to its end on a thread, into a buffer the caller can copy from at any time. When `marker` is given, the
/// marker is looked for in everything read, including the bytes past the kept limit.
fn drain_in_background<R: Read + Send + 'static>(
    pipe: Option<R>,
    marker: Option<&'static str>,
) -> Stream {
    let kept = Arc::new(Mutex::new(Zeroizing::new(Vec::with_capacity(
        OUTPUT_LIMIT + 1,
    ))));
    let seen = Arc::new(AtomicBool::new(false));
    let (sender, end) = mpsc::channel();
    let shared = Arc::clone(&kept);
    let flag = Arc::clone(&seen);
    thread::spawn(move || {
        let outcome = match pipe {
            Some(pipe) => read_capped(pipe, &shared, marker.map(|m| (m.as_bytes(), flag.as_ref()))),
            None => PipeEnd::Closed,
        };
        // If the caller has gone, the send fails and `shared` is dropped with the thread. The buffer zeroes itself then.
        let _ = sender.send(outcome);
    });
    Stream { kept, seen, end }
}

/// Copies `pipe` into `kept` up to `OUTPUT_LIMIT + 1` bytes, and reads on to the end without keeping the rest. A `watch`
/// sets its flag when its marker appears in what is read. The last bytes of each read are carried into the next, so a
/// marker split across two reads is still found. The read buffer and the carried bytes are zeroed before returning.
/// Copies the kernel or the standard library make are not zeroed.
fn read_capped<R: Read>(
    mut pipe: R,
    kept: &Mutex<Zeroizing<Vec<u8>>>,
    watch: Option<(&[u8], &AtomicBool)>,
) -> PipeEnd {
    let mut chunk = [0_u8; 8192];
    let mut carried = Zeroizing::new(Vec::new());
    let end = loop {
        match pipe.read(&mut chunk) {
            Ok(0) => break PipeEnd::Closed,
            Ok(read) => {
                let bytes = &chunk[..read];
                if let Some((marker, seen)) = watch {
                    let mut window = Zeroizing::new(carried.to_vec());
                    window.extend_from_slice(bytes);
                    if window.windows(marker.len()).any(|at| at == marker) {
                        seen.store(true, Ordering::SeqCst);
                    }
                    let keep = window.len().saturating_sub(marker.len() - 1);
                    carried = Zeroizing::new(window[keep..].to_vec());
                }
                let mut kept = kept.lock().unwrap_or_else(PoisonError::into_inner);
                let room = (OUTPUT_LIMIT + 1).saturating_sub(kept.len());
                kept.extend_from_slice(&bytes[..read.min(room)]);
            }
            Err(error) if error.kind() == ErrorKind::Interrupted => {}
            Err(_) => break PipeEnd::Failed,
        }
    };
    chunk.zeroize();
    end
}

/// Reads and checks the API key from `source`.
pub fn load_api_key(
    store: &dyn SecretStore,
    source: &SecretSource,
) -> Result<ApiKey, CredentialError> {
    load_api_key_from_any(store, std::slice::from_ref(source))
}

/// Reads and checks the OpenAI API key from `source`. A value of exactly 128 characters is refused before its form is
/// checked, because the macOS prompt keeps only that many characters and the key is then cut short.
pub fn load_openai_key(
    store: &dyn SecretStore,
    source: &SecretSource,
) -> Result<OpenAiKey, CredentialError> {
    let value = store
        .read(source)?
        .ok_or_else(|| CredentialError::Missing(source.clone()))?;
    if value.chars().count() == PROMPT_KEPT {
        return Err(CredentialError::OpenAiCutShort(source.clone()));
    }
    OpenAiKey::new(&value).ok_or_else(|| CredentialError::OpenAiMalformed(source.clone()))
}

/// Reads the API key from the first of `sources` that holds one, so a later source is a fallback for an earlier one.
/// An earlier source that holds a value which is not a key is an error, not a reason to try the next. When no source
/// holds a value, the error names the first source.
pub fn load_api_key_from_any(
    store: &dyn SecretStore,
    sources: &[SecretSource],
) -> Result<ApiKey, CredentialError> {
    for source in sources {
        if let Some(value) = store.read(source)? {
            return ApiKey::new(&value).ok_or_else(|| CredentialError::Malformed(source.clone()));
        }
    }
    let first = sources
        .first()
        .cloned()
        .ok_or(CredentialError::Store("no secret source was named"))?;
    Err(CredentialError::Missing(first))
}

/// The owner's `ant` sign-in: the Console profile that `ant auth login` creates. No token is kept here. `ant` is run for a
/// fresh access token before each attempt, because the token expires and `ant` refreshes it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AntProfile {
    program: PathBuf,
    profile: Option<String>,
    timeout: Duration,
}

impl AntProfile {
    /// The sign-in through the `ant` program found on `PATH`, which is resolved once, now. `profile`, when given, is the
    /// profile `ant` is asked for.
    pub fn on_path(profile: Option<&str>) -> Result<Self, CredentialError> {
        let program = find_on(std::env::var_os("PATH").as_deref())?;
        Self::at(program, profile)
    }

    /// The sign-in through the `ant` program at `program`, which must be an absolute path. Nothing is searched for.
    pub fn at(program: PathBuf, profile: Option<&str>) -> Result<Self, CredentialError> {
        if !program.is_absolute() {
            return Err(CredentialError::AntSignIn(
                "the ant program path must be absolute",
            ));
        }
        if profile.is_some_and(|name| !valid_profile(name)) {
            return Err(CredentialError::AntSignIn(
                "the ant profile name is not valid",
            ));
        }
        Ok(Self {
            program,
            profile: profile.map(str::to_owned),
            timeout: ANT_TIMEOUT,
        })
    }

    /// The longest one fetch can take: the limit for the command to exit, then the wait for it to be reaped. With the
    /// default limits that is about 32 seconds, before spawn retries and poll intervals. The provider counts it against
    /// each attempt.
    pub(crate) fn time_limit(&self) -> Duration {
        self.timeout.saturating_add(REAP_LIMIT)
    }

    /// Runs `ant` for an access token. The token is the trimmed standard output. Standard error is discarded, and no
    /// error carries either stream.
    pub(crate) fn fetch(&self) -> Result<AccessToken, CredentialError> {
        let mut args = ANT_TOKEN_ARGS.to_vec();
        if let Some(name) = &self.profile {
            args.extend(["--profile", name.as_str()]);
        }
        let ran = run_limited(&self.program, &args, None, self.timeout).map_err(|error| {
            CredentialError::AntSignIn(match error {
                RunError::Start => "the ant program could not be started",
                RunError::Wait => "the ant program did not finish",
                RunError::TimedOut => "the ant program did not answer in time",
                RunError::TooLarge => "the ant output is too large",
            })
        })?;
        if !ran.status.success() {
            return Err(CredentialError::AntExit {
                status: ran.status.code(),
            });
        }
        token_from_output(&ran.stdout)
    }
}

/// A profile name is 1 to 64 ASCII letters, digits, `.`, `_` or `-`, and does not start with `-`, so `ant` cannot read it
/// as an option.
fn valid_profile(name: &str) -> bool {
    (1..=PROFILE_MAX).contains(&name.len())
        && !name.starts_with('-')
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

/// The first `ant` that is an executable file in an absolute directory of `paths`. Relative and empty entries are skipped,
/// so the result does not depend on the working directory.
fn find_on(paths: Option<&OsStr>) -> Result<PathBuf, CredentialError> {
    paths
        .into_iter()
        .flat_map(std::env::split_paths)
        .filter(|dir| dir.is_absolute())
        .map(|dir| dir.join(ANT))
        .find(|candidate| is_executable(candidate))
        .ok_or(CredentialError::AntSignIn(
            "the ant program was not found on PATH",
        ))
}

/// Whether `path` is a regular file with an execute bit set. Only the mode bits are read, not the caller's access, because
/// the standard library offers no `access(X_OK)` check without a platform binding. A file that has an execute bit but
/// cannot be run then fails to start, which is reported as such.
fn is_executable(path: &Path) -> bool {
    std::fs::metadata(path)
        .is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
}

/// The access token in `ant`'s output: the trimmed text. It must be one value, at least 20 characters long, and made only
/// of letters, digits and `. _ ~ + / = -`. Output that starts with `{` is the whole credentials JSON, which is refused as
/// the foot-gun it is. The output is never part of an error.
fn token_from_output(out: &[u8]) -> Result<AccessToken, CredentialError> {
    let text = std::str::from_utf8(out)
        .map_err(|_| CredentialError::AntSignIn("the ant output is not text"))?
        .trim();
    if text.starts_with('{') {
        return Err(CredentialError::AntSignIn(
            "the ant output is a JSON document, not a bare access token",
        ));
    }
    if text.is_empty() {
        return Err(CredentialError::AntSignIn("the ant output is empty"));
    }
    if text.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err(CredentialError::AntSignIn(
            "the ant output holds more than one value",
        ));
    }
    let shaped = text.len() >= 20
        && text.bytes().all(|b| {
            b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'~' | b'+' | b'/' | b'=' | b'-')
        });
    if !shaped {
        return Err(CredentialError::AntSignIn(
            "the ant output is not an access token",
        ));
    }
    Ok(AccessToken(Zeroizing::new(text.to_owned())))
}

/// How the provider signs a request. An API key is sent as `x-api-key`. The `ant` sign-in is sent as
/// `Authorization: Bearer`, with a token fetched before each attempt. A request carries one of them, never both.
pub enum Credential {
    /// An API key, from the Keychain or an environment variable.
    ApiKey(ApiKey),
    /// The owner's `ant` sign-in.
    Ant(AntProfile),
}

impl fmt::Debug for Credential {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ApiKey(_) => f.write_str("ApiKey(<redacted>)"),
            Self::Ant(profile) => f.debug_tuple("Ant").field(profile).finish(),
        }
    }
}

impl Credential {
    /// The longest the sign-in can add to one attempt: the `ant` fetch's time limit, and nothing for an API key.
    pub(crate) fn sign_in_limit(&self) -> Duration {
        match self {
            Self::ApiKey(_) => Duration::ZERO,
            Self::Ant(profile) => profile.time_limit(),
        }
    }

    /// The secret for one attempt. An `ant` token is fetched now, so one that expired since the last attempt is replaced.
    pub(crate) fn for_attempt(&self) -> Result<Signed<'_>, CredentialError> {
        match self {
            Self::ApiKey(key) => Ok(Signed::ApiKey(key)),
            Self::Ant(profile) => profile.fetch().map(Signed::Token),
        }
    }
}

/// The secret one attempt is signed with: the key, borrowed, or a token fetched for this attempt only.
pub(crate) enum Signed<'a> {
    ApiKey(&'a ApiKey),
    Token(AccessToken),
}

impl Signed<'_> {
    /// The header that carries the secret, and its value. The value is zeroed when it is dropped.
    pub(crate) fn header(&self) -> (&'static str, Zeroizing<String>) {
        match self {
            Self::ApiKey(key) => ("x-api-key", Zeroizing::new(key.expose().to_owned())),
            Self::Token(token) => (
                "authorization",
                Zeroizing::new(format!("Bearer {}", token.expose())),
            ),
        }
    }

    /// The secret text. Replies and errors are scrubbed of it.
    pub(crate) fn text(&self) -> &str {
        match self {
            Self::ApiKey(key) => key.expose(),
            Self::Token(token) => token.expose(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsString;
    use std::fs;
    use std::time::Instant;

    const FAKE_KEY: &str = "sk-ant-api03-FAKE-TEST-KEY-0123456789";
    const LIMIT: Duration = Duration::from_secs(20);

    /// Writes a shell script that stands in for `security`, and returns its path. Each run records its arguments.
    fn stand_in(name: &str, body: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("hypertrial-model-{}", std::process::id()));
        fs::create_dir_all(&dir).expect("create the test directory");
        let path = dir.join(name);
        let args_file = dir.join(format!("{name}.args"));
        let script = format!(
            "#!/bin/sh\nprintf '%s\\n' \"$*\" > '{}'\n{body}\n",
            args_file.display()
        );
        fs::write(&path, script).expect("write the stand-in");
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).expect("make it executable");
        path
    }

    fn keychain() -> SecretSource {
        SecretSource::anthropic_keychain()
    }

    fn store(program: &Path) -> SystemStore {
        SystemStore::with_security_program(program, LIMIT)
    }

    #[test]
    fn a_key_is_read_from_the_keychain_and_the_secret_is_not_in_argv() {
        let program = stand_in("found", &format!("printf '%s\\n' '{FAKE_KEY}'"));
        let key = load_api_key(&store(&program), &keychain()).expect("the stand-in prints a key");
        assert_eq!(format!("{key:?}"), "ApiKey(<redacted>)");
        let args = fs::read_to_string(program.with_file_name("found.args"))
            .expect("the stand-in recorded its arguments");
        assert_eq!(
            args.trim(),
            "find-generic-password -s org.hypertrial.anthropic -a api-key -w"
        );
        assert!(!args.contains(FAKE_KEY));
    }

    #[test]
    fn an_item_that_does_not_exist_is_missing_not_an_error() {
        let program = stand_in("absent", "exit 44");
        assert_eq!(
            load_api_key(&store(&program), &keychain()),
            Err(CredentialError::Missing(keychain()))
        );
    }

    #[test]
    fn an_empty_item_is_missing() {
        let program = stand_in("empty", "exit 0");
        assert_eq!(store(&program).read(&keychain()), Ok(None));
    }

    #[test]
    fn a_diagnostic_on_stderr_is_a_failure_even_with_exit_zero_and_never_echoes_the_secret() {
        let program = stand_in(
            "diagnostic",
            &format!("echo 'security: the keychain is locked' >&2\nprintf '%s\\n' '{FAKE_KEY}'"),
        );
        let error = store(&program)
            .read(&keychain())
            .expect_err("a diagnostic is a failure");
        let text = error.to_string();
        assert!(!text.contains(FAKE_KEY));
        assert!(text.contains("unlock your login keychain"));
    }

    #[test]
    fn a_non_zero_exit_is_a_store_failure() {
        let program = stand_in("fails", "exit 1");
        assert!(matches!(
            store(&program).read(&keychain()),
            Err(CredentialError::Store(_))
        ));
    }

    #[test]
    fn a_value_that_is_not_a_key_is_refused_without_being_echoed() {
        let program = stand_in("not-key", "printf 'hunter2-password\\n'");
        let error = load_api_key(&store(&program), &keychain()).expect_err("not a key");
        assert_eq!(error, CredentialError::Malformed(keychain()));
        assert!(!error.to_string().contains("hunter2"));
    }

    #[test]
    fn a_keychain_that_does_not_answer_is_killed_at_the_limit() {
        // The stand-in sleeps far longer than the limit. The store must stop waiting and report a failure.
        let program = stand_in("hangs", "exec sleep 30");
        let short = SystemStore::with_security_program(&program, Duration::from_millis(300));
        let started = Instant::now();
        let error = short.read(&keychain()).expect_err("the wait is cut short");
        assert!(started.elapsed() < Duration::from_secs(10));
        assert_eq!(
            error,
            CredentialError::Store("the Keychain did not answer in time")
        );
    }

    const TOKEN: &str = "FAKE-ANT-TOKEN-0123456789";

    fn ant(program: &Path) -> AntProfile {
        AntProfile {
            program: program.to_path_buf(),
            profile: None,
            timeout: LIMIT,
        }
    }

    #[test]
    fn the_ant_token_is_the_trimmed_output_and_argv_holds_no_secret() {
        let program = stand_in("ant-token", &format!("printf '  {TOKEN}\\n'"));
        let token = ant(&program).fetch().expect("the stand-in prints a token");
        assert_eq!(token.expose(), TOKEN);
        assert_eq!(format!("{token:?}"), "AccessToken(<redacted>)");
        let args = fs::read_to_string(program.with_file_name("ant-token.args"))
            .expect("the stand-in recorded its arguments");
        assert_eq!(args.trim(), "auth print-credentials --access-token");
        assert!(!args.contains(TOKEN));
    }

    #[test]
    fn the_profile_is_passed_as_an_option_after_the_token_flag() {
        let program = stand_in("ant-profile", &format!("printf '{TOKEN}\\n'"));
        let profile = AntProfile::at(program.clone(), Some("work-1.a")).expect("a valid name");
        profile.fetch().expect("the stand-in prints a token");
        let args = fs::read_to_string(program.with_file_name("ant-profile.args"))
            .expect("the stand-in recorded its arguments");
        assert_eq!(
            args.trim(),
            "auth print-credentials --access-token --profile work-1.a"
        );
    }

    #[test]
    fn empty_output_is_refused_and_the_error_names_the_login() {
        let program = stand_in("ant-empty", "printf '\\n\\n'");
        assert_eq!(
            ant(&program).fetch().err(),
            Some(CredentialError::AntSignIn("the ant output is empty"))
        );
    }

    #[test]
    fn output_with_whitespace_inside_is_refused_without_being_echoed() {
        let program = stand_in("ant-spaces", "printf 'FAKE two-values\\n'");
        let error = ant(&program)
            .fetch()
            .expect_err("two values are not a token");
        assert!(matches!(error, CredentialError::AntSignIn(_)));
        assert!(!error.to_string().contains("FAKE"));
    }

    #[test]
    fn json_output_is_refused_as_the_whole_credentials_object_and_is_not_echoed() {
        let program = stand_in(
            "ant-json",
            r#"printf '{"access_token":"FAKE-JSON-SECRET"}\n'"#,
        );
        let error = ant(&program).fetch().expect_err("JSON is not a token");
        assert!(error.to_string().contains("JSON"));
        assert!(!error.to_string().contains("FAKE-JSON-SECRET"));
    }

    #[test]
    fn a_non_zero_exit_names_the_status_and_never_shows_the_output() {
        let program = stand_in(
            "ant-exit",
            "printf 'FAKE-STDOUT-TOKEN\\n'\necho 'FAKE-STDERR' >&2\nexit 3",
        );
        let error = ant(&program).fetch().expect_err("exit 3 is a failure");
        assert_eq!(error, CredentialError::AntExit { status: Some(3) });
        let text = error.to_string();
        assert!(text.contains("status 3"), "{text}");
        assert!(!text.contains("FAKE-"), "{text}");
    }

    #[test]
    fn a_signal_is_a_failure_without_a_status() {
        let program = stand_in("ant-signal", "kill -KILL $$");
        assert_eq!(
            ant(&program).fetch().err(),
            Some(CredentialError::AntExit { status: None })
        );
    }

    #[test]
    fn a_sign_in_that_does_not_answer_is_killed_at_the_limit() {
        let program = stand_in("ant-hangs", "exec sleep 30");
        let short = AntProfile {
            timeout: Duration::from_millis(300),
            ..ant(&program)
        };
        let started = Instant::now();
        let error = short.fetch().expect_err("the wait is cut short");
        assert!(started.elapsed() < Duration::from_secs(10));
        assert_eq!(
            error,
            CredentialError::AntSignIn("the ant program did not answer in time")
        );
    }

    #[test]
    fn a_program_that_cannot_be_started_is_a_sign_in_error() {
        let missing = PathBuf::from("/nonexistent-hypertrial-model-test/ant");
        let profile = AntProfile::at(missing, None).expect("an absolute path");
        assert_eq!(
            profile.fetch().err(),
            Some(CredentialError::AntSignIn(
                "the ant program could not be started"
            ))
        );
    }

    #[test]
    fn a_program_path_must_be_absolute_and_a_profile_name_must_be_plain() {
        assert_eq!(
            AntProfile::at(PathBuf::from("ant"), None),
            Err(CredentialError::AntSignIn(
                "the ant program path must be absolute"
            ))
        );
        let long = "a".repeat(65);
        for name in ["", "-x", "has space", "a/b", "sk-ant-leak x", long.as_str()] {
            let error = AntProfile::at(PathBuf::from("/bin/ant"), Some(name))
                .expect_err("a bad profile name is refused");
            assert_eq!(
                error,
                CredentialError::AntSignIn("the ant profile name is not valid")
            );
            assert!(!error.to_string().contains("leak"));
        }
        assert!(valid_profile(&"a".repeat(64)));
        assert!(valid_profile("work.profile_1-2"));
    }

    #[test]
    fn the_path_search_takes_the_first_executable_ant() {
        let root =
            std::env::temp_dir().join(format!("hypertrial-model-path-{}", std::process::id()));
        let (empty, with_ant) = (root.join("empty"), root.join("with-ant"));
        fs::create_dir_all(&empty).expect("create the empty directory");
        fs::create_dir_all(&with_ant).expect("create the directory with ant");
        // A file named ant that is not executable is skipped, as a shell skips it.
        fs::write(empty.join(ANT), "not a program").expect("write the file");
        let ant_file = with_ant.join(ANT);
        fs::write(&ant_file, "#!/bin/sh\nexit 0\n").expect("write ant");
        fs::set_permissions(&ant_file, fs::Permissions::from_mode(0o755)).expect("make it run");

        let both = std::env::join_paths([&empty, &with_ant]).expect("join the search path");
        assert_eq!(find_on(Some(both.as_os_str())), Ok(ant_file.clone()));
        // Relative and empty entries are skipped, so the absolute match after them is still found.
        let mixed = OsString::from(format!("relative-dir::{}", with_ant.display()));
        assert_eq!(find_on(Some(mixed.as_os_str())), Ok(ant_file.clone()));
        let none = std::env::join_paths([&empty]).expect("join the search path");
        assert_eq!(
            find_on(Some(none.as_os_str())),
            Err(CredentialError::AntSignIn(
                "the ant program was not found on PATH"
            ))
        );
        assert!(find_on(None).is_err());
    }

    #[test]
    fn a_token_is_a_bearer_header_and_a_key_is_x_api_key_never_both() {
        let token = Signed::Token(AccessToken(Zeroizing::new(TOKEN.to_owned())));
        let (name, value) = token.header();
        assert_eq!(name, "authorization");
        assert_eq!(value.as_str(), format!("Bearer {TOKEN}"));
        assert_eq!(token.text(), TOKEN);

        let key = ApiKey::new(FAKE_KEY).expect("the fake key has the key shape");
        let signed = Signed::ApiKey(&key);
        let (name, value) = signed.header();
        assert_eq!(name, "x-api-key");
        assert_eq!(value.as_str(), FAKE_KEY);
        assert_eq!(signed.text(), FAKE_KEY);
    }

    /// An `ant` profile that is stopped after `timeout`.
    fn ant_with_limit(program: &Path, timeout: Duration) -> AntProfile {
        AntProfile {
            timeout,
            ..ant(program)
        }
    }

    /// The `kill` tool, used by the tests only.
    const KILL_TOOL: &str = "/bin/kill";

    /// Whether a process with this pid is running, by the status of `kill -0`.
    fn alive(pid: &str) -> bool {
        Command::new(KILL_TOOL)
            .args(["-0", pid])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|status| status.success())
    }

    /// Ends a process a test started, with `kill -KILL`.
    fn kill_pid(pid: &str) {
        let _ = Command::new(KILL_TOOL)
            .args(["-KILL", pid])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }

    /// A file in the temporary directory, for a stand-in to write a pid to. Any old copy is removed.
    fn temp_file(name: &str) -> PathBuf {
        let path =
            std::env::temp_dir().join(format!("hypertrial-model-{}-{name}", std::process::id()));
        let _ = fs::remove_file(&path);
        path
    }

    /// The pid the stand-in wrote to `path`. It polls, since the stand-in may still be writing it.
    fn pid_from(path: &Path) -> String {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let text = fs::read_to_string(path).unwrap_or_default();
            if !text.trim().is_empty() {
                return text.trim().to_owned();
            }
            assert!(Instant::now() < deadline, "the stand-in wrote no pid");
            thread::sleep(POLL);
        }
    }

    /// Kills the grandchild a test recorded when the test ends, even if an assertion failed first. The crate does not kill
    /// grandchildren, so the test must.
    struct KillOnDrop(PathBuf);

    impl Drop for KillOnDrop {
        fn drop(&mut self) {
            if let Ok(text) = fs::read_to_string(&self.0) {
                let pid = text.trim();
                if !pid.is_empty() {
                    kill_pid(pid);
                }
            }
        }
    }

    /// The stand-in for a command that writes its own pid, starts a background sleep that holds its output and writes that
    /// pid too, then waits for the sleep.
    fn outliving_body(leader: &Path, grandchild: &Path) -> String {
        format!(
            "echo $$ > '{}'\nsleep 30 &\necho $! > '{}'\nwait",
            leader.display(),
            grandchild.display()
        )
    }

    #[test]
    fn a_grandchild_holding_stdout_after_a_clean_exit_does_not_stop_a_successful_read() {
        let grandchild_file = temp_file("ant-clean-exit.pid");
        let _grandchild = KillOnDrop(grandchild_file.clone());
        let program = stand_in(
            "ant-clean-exit",
            &format!(
                "sleep 30 &\necho $! > '{}'\nprintf '{TOKEN}\\n'",
                grandchild_file.display()
            ),
        );
        let short = ant_with_limit(&program, Duration::from_secs(5));
        let started = Instant::now();
        let token = short
            .fetch()
            .expect("the command exited 0 with its token written");
        assert!(started.elapsed() < Duration::from_secs(10));
        assert_eq!(token.expose(), TOKEN);
    }

    #[test]
    fn an_ant_command_that_outlives_the_limit_returns_at_the_limit_and_its_direct_child_is_gone() {
        let leader_file = temp_file("ant-outlives-leader.pid");
        let grandchild_file = temp_file("ant-outlives-grandchild.pid");
        let _grandchild = KillOnDrop(grandchild_file.clone());
        let program = stand_in(
            "ant-outlives",
            &outliving_body(&leader_file, &grandchild_file),
        );
        let short = ant_with_limit(&program, Duration::from_secs(5));
        let started = Instant::now();
        let error = short.fetch().expect_err("the command outlives the limit");
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "{:?}",
            started.elapsed()
        );
        assert_eq!(
            error,
            CredentialError::AntSignIn("the ant program did not answer in time")
        );
        let leader = pid_from(&leader_file);
        assert!(
            !alive(&leader),
            "the direct child {leader} is still running"
        );
    }

    #[test]
    fn a_keychain_command_that_outlives_the_limit_returns_at_the_limit_and_its_direct_child_is_gone()
     {
        let leader_file = temp_file("security-outlives-leader.pid");
        let grandchild_file = temp_file("security-outlives-grandchild.pid");
        let _grandchild = KillOnDrop(grandchild_file.clone());
        let program = stand_in(
            "security-outlives",
            &outliving_body(&leader_file, &grandchild_file),
        );
        let short = SystemStore::with_security_program(&program, Duration::from_secs(5));
        let started = Instant::now();
        let error = short
            .read(&keychain())
            .expect_err("the command outlives the limit");
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "{:?}",
            started.elapsed()
        );
        assert_eq!(
            error,
            CredentialError::Store("the Keychain did not answer in time")
        );
        let leader = pid_from(&leader_file);
        assert!(
            !alive(&leader),
            "the direct child {leader} is still running"
        );
    }

    /// A reader over fixed pieces, so a test controls where each read ends.
    struct Pieces(std::collections::VecDeque<Vec<u8>>);

    impl Read for Pieces {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            let Some(front) = self.0.front_mut() else {
                return Ok(0);
            };
            let n = front.len().min(buf.len());
            buf[..n].copy_from_slice(&front[..n]);
            front.drain(..n);
            if front.is_empty() {
                self.0.pop_front();
            }
            Ok(n)
        }
    }

    #[test]
    fn the_stderr_marker_is_found_when_a_read_splits_it() {
        let pieces = Pieces(vec![b"aaaasecu".to_vec(), b"rity:".to_vec()].into());
        let stream = drain_in_background(Some(pieces), Some(DIAGNOSTIC));
        let (_, seen) = stream.finish(Instant::now() + LIMIT).expect("read in time");
        assert!(seen);
    }

    #[test]
    fn the_stderr_marker_is_found_after_the_kept_limit_and_the_kept_bytes_stop_at_the_limit() {
        let mut pieces: std::collections::VecDeque<Vec<u8>> =
            std::iter::repeat_n(vec![b'a'; 1000], 100).collect();
        pieces.push_back(b"security: denied".to_vec());
        let stream = drain_in_background(Some(Pieces(pieces)), Some(DIAGNOSTIC));
        let (kept, seen) = stream.finish(Instant::now() + LIMIT).expect("read in time");
        assert!(seen, "the marker past the kept limit is still seen");
        assert_eq!(kept.len(), OUTPUT_LIMIT + 1);
    }

    #[test]
    fn a_pipe_read_error_is_a_wait_failure_and_not_an_empty_output() {
        struct Broken;
        impl Read for Broken {
            fn read(&mut self, _: &mut [u8]) -> std::io::Result<usize> {
                Err(std::io::Error::other("the pipe is broken"))
            }
        }
        let stream = drain_in_background(Some(Broken), None);
        assert_eq!(
            stream.finish(Instant::now() + LIMIT).err(),
            Some(RunError::Wait)
        );
    }

    #[test]
    fn output_over_the_limit_is_refused_for_both_sources() {
        let big = "head -c 70000 /dev/zero | tr '\\0' a";
        let ant_program = stand_in("ant-big", big);
        assert_eq!(
            ant(&ant_program).fetch().err(),
            Some(CredentialError::AntSignIn("the ant output is too large"))
        );
        let security = stand_in("security-big", big);
        assert_eq!(
            SystemStore::with_security_program(&security, LIMIT).read(&keychain()),
            Err(CredentialError::Store("the Keychain item is too large"))
        );
    }

    #[test]
    fn a_token_must_be_long_and_plainly_shaped_and_is_never_echoed() {
        let short = stand_in("ant-short", "printf 'FAKE-ANT-1\\n'");
        let error = ant(&short).fetch().expect_err("too short");
        assert_eq!(
            error,
            CredentialError::AntSignIn("the ant output is not an access token")
        );
        let odd = stand_in("ant-odd", "printf 'FAKE$ABCDEFGHIJKLMNOPQRSTUVWXYZ\\n'");
        let error = ant(&odd).fetch().err();
        assert_eq!(
            error,
            Some(CredentialError::AntSignIn(
                "the ant output is not an access token"
            ))
        );
        assert!(!format!("{error:?}").contains("FAKE"));
        let plain = stand_in(
            "ant-plain",
            "printf 'FAKE-ABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789=~+/._-\\n'",
        );
        assert!(ant(&plain).fetch().is_ok());
    }

    #[test]
    fn a_sign_in_limit_is_the_ant_timeout_and_nothing_for_a_key() {
        let profile = AntProfile::at(PathBuf::from("/bin/ant"), None).expect("absolute");
        assert_eq!(
            Credential::Ant(profile).sign_in_limit(),
            Duration::from_secs(32)
        );
        let key = ApiKey::new(FAKE_KEY).expect("shape");
        assert_eq!(Credential::ApiKey(key).sign_in_limit(), Duration::ZERO);
    }

    #[test]
    fn the_credential_debug_output_shows_the_key_as_redacted() {
        let key = ApiKey::new(FAKE_KEY).expect("shape");
        assert_eq!(
            format!("{:?}", Credential::ApiKey(key)),
            "ApiKey(<redacted>)"
        );
    }

    // The OpenAI item is read through these fakes only. The values are fake, and the real Keychain is never reached: each
    // store is built with `with_native`, and the status codes are the Security framework's, from the macOS SDK's SecBase.h.
    const FAKE_OPENAI_KEY: &str = "sk-FAKE-TEST-KEY-0123456789";
    const USER_CANCELED: i32 = -128;
    const AUTH_FAILED: i32 = -25293;
    const NOT_AVAILABLE: i32 = -25291;
    const INTERACTION_NOT_ALLOWED: i32 = -25308;
    const INTERACTION_REQUIRED: i32 = -25315;

    fn openai_item() -> SecretSource {
        SecretSource::openai_keychain()
    }

    /// A program path that must not run. If a read of the OpenAI item reached `security`, the spawn would fail.
    fn no_security() -> PathBuf {
        PathBuf::from("/nonexistent/hypertrial-security-must-not-run")
    }

    fn with_fake(native: NativeRead) -> SystemStore {
        SystemStore::with_native(&no_security(), native, LIMIT)
    }

    fn found(_service: &str, _account: &str) -> Result<Vec<u8>, NativeFailure> {
        Ok(FAKE_OPENAI_KEY.as_bytes().to_vec())
    }

    fn found_with_a_newline(_service: &str, _account: &str) -> Result<Vec<u8>, NativeFailure> {
        Ok(format!("{FAKE_OPENAI_KEY}\n").into_bytes())
    }

    fn missing(_service: &str, _account: &str) -> Result<Vec<u8>, NativeFailure> {
        Err(NativeFailure::Status(ITEM_NOT_FOUND))
    }

    fn denied(_service: &str, _account: &str) -> Result<Vec<u8>, NativeFailure> {
        Err(NativeFailure::Status(USER_CANCELED))
    }

    fn auth_failed(_service: &str, _account: &str) -> Result<Vec<u8>, NativeFailure> {
        Err(NativeFailure::Status(AUTH_FAILED))
    }

    fn locked(_service: &str, _account: &str) -> Result<Vec<u8>, NativeFailure> {
        Err(NativeFailure::Status(INTERACTION_NOT_ALLOWED))
    }

    fn interaction_required(_service: &str, _account: &str) -> Result<Vec<u8>, NativeFailure> {
        Err(NativeFailure::Status(INTERACTION_REQUIRED))
    }

    fn not_available(_service: &str, _account: &str) -> Result<Vec<u8>, NativeFailure> {
        Err(NativeFailure::Status(NOT_AVAILABLE))
    }

    fn not_text(_service: &str, _account: &str) -> Result<Vec<u8>, NativeFailure> {
        Ok(vec![0xff, 0xfe, b'x'])
    }

    fn cut_short(_service: &str, _account: &str) -> Result<Vec<u8>, NativeFailure> {
        Ok(format!("sk-FAKE-{}", "a".repeat(120)).into_bytes())
    }

    fn too_slow(_service: &str, _account: &str) -> Result<Vec<u8>, NativeFailure> {
        std::thread::sleep(Duration::from_secs(2));
        Ok(FAKE_OPENAI_KEY.as_bytes().to_vec())
    }

    fn no_keychain(_service: &str, _account: &str) -> Result<Vec<u8>, NativeFailure> {
        Err(NativeFailure::NoKeychain)
    }

    fn must_not_be_called(_service: &str, _account: &str) -> Result<Vec<u8>, NativeFailure> {
        panic!("the Claude item is read through security, not through the native read")
    }

    #[test]
    fn the_openai_key_is_read_through_the_native_read_and_security_never_runs() {
        let key = load_openai_key(&with_fake(found), &openai_item()).expect("the fake holds a key");
        assert_eq!(key.expose(), FAKE_OPENAI_KEY);
        assert_eq!(format!("{key:?}"), "OpenAiKey(<redacted>)");
    }

    #[test]
    fn a_newline_at_the_end_of_the_item_is_not_part_of_the_key() {
        let key = load_openai_key(&with_fake(found_with_a_newline), &openai_item())
            .expect("the fake holds a key");
        assert_eq!(key.expose(), FAKE_OPENAI_KEY);
    }

    #[test]
    fn an_openai_item_that_does_not_exist_is_missing() {
        let store = with_fake(missing);
        assert_eq!(store.read(&openai_item()), Ok(None));
        assert_eq!(
            load_openai_key(&store, &openai_item()).expect_err("missing"),
            CredentialError::Missing(openai_item())
        );
    }

    fn empty(_service: &str, _account: &str) -> Result<Vec<u8>, NativeFailure> {
        Ok(Vec::new())
    }

    #[test]
    fn an_openai_item_that_is_empty_is_missing() {
        assert_eq!(with_fake(empty).read(&openai_item()), Ok(None));
    }

    #[test]
    fn a_refused_or_failed_openai_read_keeps_the_keychain_message_and_names_no_key() {
        for native in [denied as NativeRead, auth_failed] {
            let error = with_fake(native).read(&openai_item()).expect_err("refused");
            assert_eq!(error, CredentialError::Store(KEYCHAIN_FAILED));
            assert!(!error.to_string().contains("sk-"));
        }
    }

    #[test]
    fn a_locked_keychain_keeps_the_keychain_message() {
        for native in [locked as NativeRead, interaction_required, not_available] {
            assert_eq!(
                with_fake(native).read(&openai_item()),
                Err(CredentialError::Store(KEYCHAIN_FAILED))
            );
        }
    }

    #[test]
    fn an_openai_item_that_is_not_text_is_refused_without_its_bytes() {
        let error = with_fake(not_text)
            .read(&openai_item())
            .expect_err("not text");
        assert_eq!(
            error,
            CredentialError::Store("the Keychain item is not text")
        );
        assert!(!error.to_string().contains('\u{fffd}'));
    }

    #[test]
    fn an_openai_key_of_128_characters_is_refused_as_cut_short() {
        let error = load_openai_key(&with_fake(cut_short), &openai_item()).expect_err("cut short");
        assert_eq!(error, CredentialError::OpenAiCutShort(openai_item()));
        assert!(!error.to_string().contains("sk-"));
    }

    #[test]
    fn an_openai_read_that_is_too_slow_is_given_up_at_its_limit() {
        let store = SystemStore::with_native(&no_security(), too_slow, Duration::from_millis(50));
        let started = Instant::now();
        assert_eq!(
            store.read(&openai_item()),
            Err(CredentialError::Store(
                "the Keychain did not answer in time"
            ))
        );
        assert!(started.elapsed() < Duration::from_secs(1));
    }

    #[test]
    fn an_openai_read_whose_thread_ends_without_an_answer_is_a_read_that_did_not_finish() {
        assert_eq!(
            with_fake(must_not_be_called).read(&openai_item()),
            Err(CredentialError::Store("the Keychain did not finish"))
        );
    }

    #[test]
    fn off_macos_the_openai_key_is_refused_with_a_message_that_names_the_macos_keychain() {
        let error =
            load_openai_key(&with_fake(no_keychain), &openai_item()).expect_err("no keychain");
        assert_eq!(
            error.to_string(),
            "the secret store could not be read: the OpenAI key needs the macOS Keychain, which this system does not have"
        );
    }

    #[test]
    fn the_claude_item_is_still_read_through_security_and_not_the_native_read() {
        let program = stand_in(
            "claude-through-security",
            &format!("printf '%s\\n' '{FAKE_KEY}'"),
        );
        let store = SystemStore::with_native(&program, must_not_be_called, LIMIT);
        load_api_key(&store, &keychain()).expect("the stand-in prints a key");
    }

    /// Answers with the item's service and account, so a test can see the order they are given in.
    fn echo_item(service: &str, account: &str) -> Result<Vec<u8>, NativeFailure> {
        Ok(format!("{service}/{account}").into_bytes())
    }

    #[test]
    fn the_native_read_is_given_the_service_and_then_the_account() {
        let text = with_fake(echo_item)
            .read(&openai_item())
            .expect("reads")
            .expect("present");
        assert_eq!(text.as_str(), "hypertrial-openai/openai");
    }

    #[test]
    fn an_item_that_matches_only_the_service_or_only_the_account_is_read_through_security() {
        let service_only = stand_in("service-only", &format!("printf '%s\\n' '{FAKE_KEY}'"));
        let source = SecretSource::Keychain {
            service: OPENAI_KEYCHAIN_SERVICE.to_owned(),
            account: "other".to_owned(),
        };
        let store = SystemStore::with_native(&service_only, refusing_native, LIMIT);
        assert!(store.read(&source).expect("security answers").is_some());
        let args = fs::read_to_string(service_only.with_file_name("service-only.args"))
            .expect("the stand-in recorded its arguments");
        assert_eq!(
            args.trim(),
            "find-generic-password -s hypertrial-openai -a other -w"
        );

        let account_only = stand_in("account-only", &format!("printf '%s\\n' '{FAKE_KEY}'"));
        let source = SecretSource::Keychain {
            service: "other".to_owned(),
            account: OPENAI_KEYCHAIN_ACCOUNT.to_owned(),
        };
        let store = SystemStore::with_native(&account_only, refusing_native, LIMIT);
        assert!(store.read(&source).expect("security answers").is_some());
        let args = fs::read_to_string(account_only.with_file_name("account-only.args"))
            .expect("the stand-in recorded its arguments");
        assert_eq!(args.trim(), "find-generic-password -s other -a openai -w");
    }

    #[test]
    fn the_openai_read_waits_at_most_120_seconds_for_the_owner() {
        assert_eq!(SystemStore::new().native_timeout, Duration::from_secs(120));
        assert_eq!(OPENAI_KEYCHAIN_LIMIT, Duration::from_secs(120));
    }
}
