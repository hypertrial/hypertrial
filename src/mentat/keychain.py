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


def set_key(key: str) -> None:
    if not _FORMAT.fullmatch(key):
        raise ValueError("The key must be sk- followed by 20 to 200 letters, digits, - or _")
    result = _run(["-i"], stdin=f"add-generic-password -U -s {SERVICE} -a {ACCOUNT} -w {key}\n")
    if result.returncode != 0:
        raise _failed(result)


def clear_key() -> None:
    result = _run(["-i"], stdin=f"delete-generic-password -s {SERVICE} -a {ACCOUNT}\n")
    if result.returncode not in (0, _NOT_FOUND):
        raise _failed(result)


def read_key() -> str | None:
    result = _run(["find-generic-password", "-s", SERVICE, "-a", ACCOUNT, "-w"])
    if result.returncode == _NOT_FOUND:
        return None
    if result.returncode != 0:
        raise _failed(result)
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
