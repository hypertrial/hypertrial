//! The Anthropic API key: read from the macOS Keychain, or from an environment variable the caller names. Never from
//! a file in the repository. The key is held in [`ApiKey`], whose `Debug` and `Display` print nothing of it.

use std::fmt;
use std::io::Read;
#[cfg(test)]
use std::path::Path;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

/// The Keychain service name v1 stores the key under.
pub const KEYCHAIN_SERVICE: &str = "org.hypertrial.anthropic";
/// The Keychain account name v1 stores the key under.
pub const KEYCHAIN_ACCOUNT: &str = "api-key";
const SECURITY: &str = "/usr/bin/security";
/// `security` exits with this status when the item does not exist. It is the expected answer, not a failure.
const NOT_FOUND: i32 = 44;
/// A Keychain prompt in a headless run must not hang the caller.
const KEYCHAIN_TIMEOUT: Duration = Duration::from_secs(30);
/// `security` prints its failures to stderr, sometimes with a zero exit status.
const DIAGNOSTIC: &str = "security:";

/// An Anthropic API key. It is shaped like `sk-ant-` followed by 20 to 300 letters, digits, `-` or `_`.
///
/// `Debug` and `Display` print a placeholder, so the key cannot reach a log or an error through formatting. The only
/// way to read it is inside this crate, to set a request header. It is not `Clone`, so there is one copy to manage.
///
/// On drop the buffer is overwritten with zeros before it is freed. This is best effort: it does not reach copies the
/// operating system or the HTTP client may have made.
#[derive(PartialEq, Eq)]
pub struct ApiKey(String);

impl Drop for ApiKey {
    fn drop(&mut self) {
        let length = self.0.len();
        self.0.clear();
        // Writes zeros over the bytes that held the key, within the same allocation.
        self.0.extend(std::iter::repeat_n('\0', length));
        self.0.clear();
    }
}

impl ApiKey {
    /// Accepts `value` if it has the key shape. The value is not echoed in any error.
    pub fn new(value: &str) -> Option<Self> {
        let body = value.strip_prefix("sk-ant-")?;
        let valid = (20..=300).contains(&body.len())
            && body
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_');
        valid.then(|| Self(value.to_owned()))
    }

    /// The key text, for the request header only.
    pub(crate) fn expose(&self) -> &str {
        &self.0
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

/// A key could not be loaded. No variant carries the secret.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CredentialError {
    /// The secret is not set in its source.
    Missing(SecretSource),
    /// The secret is set but is not shaped like an API key.
    Malformed(SecretSource),
    /// The store could not be read. The reason is a fixed phrase.
    Store(&'static str),
}

impl fmt::Display for CredentialError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Missing(source) => write!(f, "no API key is set in {source}"),
            Self::Malformed(source) => write!(
                f,
                "the API key in {source} is not in the expected form (sk-ant- followed by 20 to 300 letters, digits, - or _)"
            ),
            Self::Store(reason) => write!(f, "the secret store could not be read: {reason}"),
        }
    }
}

impl std::error::Error for CredentialError {}

/// Reads secrets from their sources. The real store is [`SystemStore`]; tests inject their own.
pub trait SecretStore: Send + Sync {
    /// The secret at `source`, or `None` when it is not set.
    fn read(&self, source: &SecretSource) -> Result<Option<String>, CredentialError>;
}

/// The real stores: the macOS Keychain through `security`, and environment variables.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SystemStore {
    security: PathBuf,
    timeout: Duration,
}

impl SystemStore {
    /// The store that runs `/usr/bin/security`.
    pub fn new() -> Self {
        Self {
            security: PathBuf::from(SECURITY),
            timeout: KEYCHAIN_TIMEOUT,
        }
    }

    /// The store that runs `program` in place of `security`, with a short limit. Only unit tests use it, so no test
    /// can reach the real Keychain.
    #[cfg(test)]
    pub(crate) fn with_security_program(program: &Path, timeout: Duration) -> Self {
        Self {
            security: program.to_path_buf(),
            timeout,
        }
    }

    fn keychain(&self, service: &str, account: &str) -> Result<Option<String>, CredentialError> {
        let mut child = Command::new(&self.security)
            .args(["find-generic-password", "-s", service, "-a", account, "-w"])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|_| CredentialError::Store("the Keychain tool could not be started"))?;
        let stdout = read_in_background(child.stdout.take());
        let stderr = read_in_background(child.stderr.take());
        let status = wait_with_limit(&mut child, self.timeout)?;
        let out = stdout.join().unwrap_or_default();
        let err = stderr.join().unwrap_or_default();
        if status.code() == Some(NOT_FOUND) {
            return Ok(None);
        }
        if !status.success() || String::from_utf8_lossy(&err).contains(DIAGNOSTIC) {
            return Err(CredentialError::Store(
                "macOS Keychain access failed; unlock your login keychain",
            ));
        }
        let text = String::from_utf8(out)
            .map_err(|_| CredentialError::Store("the Keychain item is not text"))?;
        let value = text.trim_end_matches('\n');
        Ok((!value.is_empty()).then(|| value.to_owned()))
    }
}

impl Default for SystemStore {
    fn default() -> Self {
        Self::new()
    }
}

impl SecretStore for SystemStore {
    fn read(&self, source: &SecretSource) -> Result<Option<String>, CredentialError> {
        match source {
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
                    Some(value) => value.into_string().map(Some).map_err(|_| {
                        CredentialError::Store("the environment variable is not text")
                    }),
                }
            }
        }
    }
}

fn read_in_background<R: Read + Send + 'static>(pipe: Option<R>) -> thread::JoinHandle<Vec<u8>> {
    thread::spawn(move || {
        let mut bytes = Vec::new();
        if let Some(mut pipe) = pipe {
            // A read error leaves what was read so far; the caller judges the exit status and the text.
            let _ = pipe.read_to_end(&mut bytes);
        }
        bytes
    })
}

fn wait_with_limit(
    child: &mut std::process::Child,
    timeout: Duration,
) -> Result<std::process::ExitStatus, CredentialError> {
    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return Ok(status),
            Ok(None) if Instant::now() < deadline => thread::sleep(Duration::from_millis(20)),
            Ok(None) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(CredentialError::Store(
                    "the Keychain did not answer in time",
                ));
            }
            Err(_) => return Err(CredentialError::Store("the Keychain tool did not finish")),
        }
    }
}

/// Reads and checks the API key from `source`.
pub fn load_api_key(
    store: &dyn SecretStore,
    source: &SecretSource,
) -> Result<ApiKey, CredentialError> {
    load_api_key_from_any(store, std::slice::from_ref(source))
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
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
}
