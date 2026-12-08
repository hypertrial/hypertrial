"""Mentat's secrets in the macOS Keychain, as generic passwords: the OpenAI API key and the Notion token.

Every access goes through /usr/bin/security. The secret reaches it only on stdin, never in argv.
"""

import re
import subprocess
from typing import Any, NamedTuple

SECURITY = "/usr/bin/security"  # tests point this at a fake
_NOT_FOUND = 44  # errSecItemNotFound
_TIMEOUT_SECONDS = 30  # a Keychain prompt in a headless run must not hang the caller
_DIAGNOSTIC = "security:"  # security prints its failures to stderr, sometimes with exit 0


class KeychainError(RuntimeError):
    """The Keychain could not be read or written. The message never contains the secret."""


class Item(NamedTuple):
    service: str
    account: str
    pattern: re.Pattern  # no quoting needed on the security -i line
    message: str  # refusal text for a value that does not match the pattern


OPENAI = Item("org.hypertrial.mentat.openai", "api-key", re.compile(r"sk-[A-Za-z0-9_-]{20,200}"),
              "The key must be sk- followed by 20 to 200 letters, digits, - or _")
NOTION = Item("org.hypertrial.mentat.notion", "token", re.compile(r"(?:ntn|secret)_[A-Za-z0-9]{20,200}"),
              "The token must be ntn_ or secret_ followed by 20 to 200 letters or digits")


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


def store(item: Item, value: str) -> None:
    if not item.pattern.fullmatch(value):
        raise ValueError(item.message)
    _checked(_run(["-i"], stdin=f"add-generic-password -U -s {item.service} -a {item.account} -w {value}\n"))
    if read(item) != value:
        raise KeychainError("macOS Keychain did not keep the secret; unlock your login keychain")


def delete(item: Item) -> None:
    if read(item) is None:  # an unset secret is already clear, and delete would report it missing
        return
    _checked(_run(["-i"], stdin=f"delete-generic-password -s {item.service} -a {item.account}\n"))
    if read(item) is not None:
        raise KeychainError("macOS Keychain did not remove the secret; unlock your login keychain")


def read(item: Item) -> str | None:
    result = _run(["find-generic-password", "-s", item.service, "-a", item.account, "-w"])
    if result.returncode == _NOT_FOUND:  # security also prints a diagnostic here; that is the expected answer
        return None
    _checked(result)
    return result.stdout.rstrip("\n") or None


def present(item: Item) -> bool:
    """Whether the item exists. find without -w never prints the secret."""
    result = _run(["find-generic-password", "-s", item.service, "-a", item.account])
    if result.returncode == _NOT_FOUND:
        return False
    _checked(result)
    return True


def status(item: Item) -> dict[str, Any]:
    """Report presence, source and the last 4 characters for diagnostics and Duke; the secret is never returned."""
    try:
        value = read(item)
    except KeychainError as exc:
        return {"present": False, "source": None, "last4": None, "error": str(exc)}
    if value is None:
        return {"present": False, "source": None, "last4": None}
    return {"present": True, "source": "keychain", "last4": value[-4:]}
