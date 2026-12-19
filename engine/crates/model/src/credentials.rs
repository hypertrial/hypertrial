//! The Anthropic credential. An API key is read from the macOS Keychain, or from an environment variable the caller
//! names. The owner's `ant` sign-in is read by running `ant`, for an access token before each attempt. Neither is read
//! from a file in the repository, or from a file under `~/.config/anthropic`. The key is held in [`ApiKey`], whose
//! `Debug` and `Display` print nothing of it. A [`Credential`] says which of the two signs a request.

use std::ffi::OsStr;
use std::fmt;
use std::io::Read;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};
use zeroize::Zeroizing;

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
/// The `ant` program's name on `PATH`.
const ANT: &str = "ant";
/// The `ant` arguments that print the bare access token. Without `--access-token` it prints the whole credentials
/// JSON, which is never read.
const ANT_TOKEN_ARGS: [&str; 3] = ["auth", "print-credentials", "--access-token"];
/// A sign-in command that does not answer within 30 seconds is killed, as the Keychain command is.
const ANT_TIMEOUT: Duration = Duration::from_secs(30);
/// The longest profile name `ant` is given.
const PROFILE_MAX: usize = 64;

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
            Self::Store(reason) => write!(f, "the secret store could not be read: {reason}"),
            Self::AntSignIn(reason) => write!(f, "the ant sign-in cannot be used: {reason}"),
            Self::AntExit {
                status: Some(status),
            } => write!(
                f,
                "`ant auth print-credentials --access-token` exited with status {status}; run `ant auth login`, then try again"
            ),
            Self::AntExit { status: None } => write!(
                f,
                "`ant auth print-credentials --access-token` was stopped by a signal; run `ant auth login`, then try again"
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

    fn keychain(
        &self,
        service: &str,
        account: &str,
    ) -> Result<Option<Zeroizing<String>>, CredentialError> {
        let mut child = Command::new(&self.security)
            .args(["find-generic-password", "-s", service, "-a", account, "-w"])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|_| CredentialError::Store("the Keychain tool could not be started"))?;
        let stdout = read_in_background(child.stdout.take());
        let stderr = read_in_background(child.stderr.take());
        let status = wait_with_limit(&mut child, self.timeout)
            .map_err(|_| CredentialError::Store("the Keychain tool did not finish"))?
            .ok_or(CredentialError::Store(
                "the Keychain did not answer in time",
            ))?;
        let out = Zeroizing::new(stdout.join().unwrap_or_default());
        let err = stderr.join().unwrap_or_default();
        if status.code() == Some(NOT_FOUND) {
            return Ok(None);
        }
        if !status.success() || String::from_utf8_lossy(&err).contains(DIAGNOSTIC) {
            return Err(CredentialError::Store(
                "macOS Keychain access failed; unlock your login keychain",
            ));
        }
        let text = std::str::from_utf8(&out)
            .map_err(|_| CredentialError::Store("the Keychain item is not text"))?;
        let value = text.trim_end_matches('\n');
        Ok((!value.is_empty()).then(|| Zeroizing::new(value.to_owned())))
    }
}

impl Default for SystemStore {
    fn default() -> Self {
        Self::new()
    }
}

impl SecretStore for SystemStore {
    fn read(&self, source: &SecretSource) -> Result<Option<Zeroizing<String>>, CredentialError> {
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

/// Waits for `child` to exit. If it has not exited by `timeout`, it is killed and `None` is returned.
fn wait_with_limit(
    child: &mut std::process::Child,
    timeout: Duration,
) -> std::io::Result<Option<std::process::ExitStatus>> {
    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait()? {
            Some(status) => return Ok(Some(status)),
            None if Instant::now() < deadline => thread::sleep(Duration::from_millis(20)),
            None => {
                let _ = child.kill();
                let _ = child.wait();
                return Ok(None);
            }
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

    /// Runs `ant` for an access token. The token is the trimmed standard output. Standard error is discarded, and no
    /// error carries either stream.
    pub(crate) fn fetch(&self) -> Result<AccessToken, CredentialError> {
        let mut command = Command::new(&self.program);
        command.args(ANT_TOKEN_ARGS);
        if let Some(name) = &self.profile {
            command.args(["--profile", name.as_str()]);
        }
        let mut child = command
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|_| CredentialError::AntSignIn("the ant program could not be started"))?;
        let stdout = read_in_background(child.stdout.take());
        let _ = read_in_background(child.stderr.take());
        let status = wait_with_limit(&mut child, self.timeout)
            .map_err(|_| CredentialError::AntSignIn("the ant program did not finish"))?
            .ok_or(CredentialError::AntSignIn(
                "the ant program did not answer in time",
            ))?;
        let out = Zeroizing::new(stdout.join().unwrap_or_default());
        if !status.success() {
            return Err(CredentialError::AntExit {
                status: status.code(),
            });
        }
        token_from_output(&out)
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

/// The first executable `ant` in `paths`, found as a shell finds it. A match that is not an absolute path is refused,
/// because it would depend on the working directory.
fn find_on(paths: Option<&OsStr>) -> Result<PathBuf, CredentialError> {
    let found = paths
        .into_iter()
        .flat_map(std::env::split_paths)
        .map(|dir| dir.join(ANT))
        .find(|candidate| is_executable(candidate))
        .ok_or(CredentialError::AntSignIn(
            "the ant program was not found on PATH",
        ))?;
    if !found.is_absolute() {
        return Err(CredentialError::AntSignIn(
            "the ant program on PATH is not an absolute path",
        ));
    }
    Ok(found)
}

fn is_executable(path: &Path) -> bool {
    std::fs::metadata(path)
        .is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
}

/// The access token in `ant`'s output: the trimmed text, which must be one value with no whitespace or control character
/// in it. Output that starts with `{` is the whole credentials JSON, which is refused as the foot-gun it is. The output is
/// never part of an error.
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
        return Err(CredentialError::AntSignIn(
            "the ant output is empty; run `ant auth login`",
        ));
    }
    if text.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err(CredentialError::AntSignIn(
            "the ant output holds more than one value",
        ));
    }
    Ok(AccessToken(Zeroizing::new(text.to_owned())))
}

/// How the provider signs a request. An API key is sent as `x-api-key`. The `ant` sign-in is sent as
/// `Authorization: Bearer`, with a token fetched before each attempt. A request carries one of them, never both.
#[derive(Debug)]
pub enum Credential {
    /// An API key, from the Keychain or an environment variable.
    ApiKey(ApiKey),
    /// The owner's `ant` sign-in.
    Ant(AntProfile),
}

impl Credential {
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
            Some(CredentialError::AntSignIn(
                "the ant output is empty; run `ant auth login`"
            ))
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
        assert!(text.contains("ant auth login"), "{text}");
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
        assert_eq!(find_on(Some(both.as_os_str())), Ok(ant_file));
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
}
