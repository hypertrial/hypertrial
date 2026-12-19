//! The Anthropic API key: read from the macOS Keychain, or from an environment variable the caller names. Never from
//! a file in the repository. The key is held in [`ApiKey`], whose `Debug` and `Display` print nothing of it.

use std::fmt;
use std::io::Read;
use std::path::{Path, PathBuf};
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
/// way to read it is inside this crate, to set a request header.
#[derive(Clone, PartialEq, Eq)]
pub struct ApiKey(String);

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
}

impl SystemStore {
    /// The store that runs `/usr/bin/security`.
    pub fn new() -> Self {
        Self {
            security: PathBuf::from(SECURITY),
        }
    }

    /// The store that runs `program` in place of `security`. Only for tests, which must not reach the real Keychain.
    pub fn with_security_program(program: &Path) -> Self {
        Self {
            security: program.to_path_buf(),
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
        let status = wait_with_limit(&mut child)?;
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
) -> Result<std::process::ExitStatus, CredentialError> {
    let deadline = Instant::now() + KEYCHAIN_TIMEOUT;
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
