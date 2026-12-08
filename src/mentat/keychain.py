"""The OpenAI API key in the macOS Keychain, as a generic password.

Every access goes through /usr/bin/security. The secret reaches it only on stdin, never in argv.
"""

import re
import subprocess
from typing import Any

SECURITY = "/usr/bin/security"  # tests point this at a fake
SERVICE = "org.hypertrial.mentat.openai"
ACCOUNT = "api-key"
_NOT_FOUND = 44  # errSecItemNotFound
_TIMEOUT_SECONDS = 30  # a Keychain prompt in a headless run must not hang the caller
_FORMAT = re.compile(r"sk-[A-Za-z0-9_-]{20,200}")  # no quoting needed on the security -i line
_DIAGNOSTIC = "security:"  # security prints its failures to stderr, sometimes with exit 0


class KeychainError(RuntimeError):
    """The Keychain could not be read or written. The message never contains the key."""


def _run(args: list[str], stdin: str | None = None) -> subprocess.CompletedProcess:
    try:
        return subprocess.run([SECURITY, *args], input=stdin, capture_output=True, text=True,
                              timeout=_TIMEOUT_SECONDS, check=False)
    except (OSError, subprocess.TimeoutExpired) as exc:
        raise KeychainError(f"macOS Keychain access failed ({type(exc).__name__})") from exc


def _failed(result: subprocess.CompletedProcess) -> KeychainError:
    return KeychainError(f"macOS Keychain access failed (security exited {result.returncode}); unlock your login keychain")


def _checked(result: subprocess.CompletedProcess) -> None:
    """The exit code alone is not success: a security diagnostic on stderr is a failure too."""
    if result.returncode != 0 or _DIAGNOSTIC in result.stderr:
        raise _failed(result)


def set_key(key: str) -> None:
    if not _FORMAT.fullmatch(key):
        raise ValueError("The key must be sk- followed by 20 to 200 letters, digits, - or _")
    _checked(_run(["-i"], stdin=f"add-generic-password -U -s {SERVICE} -a {ACCOUNT} -w {key}\n"))
    if read_key() != key:
        raise KeychainError("macOS Keychain did not keep the key; unlock your login keychain")


def clear_key() -> None:
    if read_key() is None:  # an unset key is already clear, and delete would report it missing
        return
    _checked(_run(["-i"], stdin=f"delete-generic-password -s {SERVICE} -a {ACCOUNT}\n"))
    if read_key() is not None:
        raise KeychainError("macOS Keychain did not remove the key; unlock your login keychain")


def read_key() -> str | None:
    result = _run(["find-generic-password", "-s", SERVICE, "-a", ACCOUNT, "-w"])
    if result.returncode == _NOT_FOUND:  # security also prints a diagnostic here; that is the expected answer
        return None
    _checked(result)
    return result.stdout.rstrip("\n") or None


def key_status() -> dict[str, Any]:
    """Report presence, source and the last 4 characters for diagnostics and Duke; the key is never returned."""
    try:
        key = read_key()
    except KeychainError as exc:
        return {"present": False, "source": None, "last4": None, "error": str(exc)}
    if key is None:
        return {"present": False, "source": None, "last4": None}
    return {"present": True, "source": "keychain", "last4": key[-4:]}
