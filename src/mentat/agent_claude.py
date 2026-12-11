"""Direct Anthropic Messages API backend: one structured-output call per prompt, with no tools offered.

The caller validates the returned JSON against its own schema.
"""

import contextlib
import os
import random
import re
import shutil
import socket
import subprocess
import threading
import time
from typing import Any, Literal

import anthropic
import httpx2
from anthropic.lib.streaming import MessageStream

from .pricing import claude_units
from .runtime import OUTPUT_LIMIT

MODEL = "claude-haiku-5-5"
_BASE_URL = "https://api.anthropic.com"  # tests monkeypatch this
MAX_TOKENS = 128000  # the model's maximum output, thinking included; 64000 ran out during thinking in a live audit
Effort = Literal["high", "xhigh"]
EFFORTS: tuple[Effort, ...] = (
    "high",
    "xhigh",
)  # Owner 2026-12-10: audits and checks run at high, everything else at xhigh
_MAX_ATTEMPTS = 4  # only 429, 5xx and connection errors retry; billing and other 4xx do not
_RETRY_AFTER_LIMIT = 60.0
_ANT_TIMEOUT_SECONDS = 30
_CREDENTIAL_ENV = ("ANTHROPIC_API_KEY", "ANTHROPIC_AUTH_TOKEN")
_ERROR_LIMIT = 500
# Structured outputs reject these keywords; the caller's own validation still checks the answer.
_UNSUPPORTED_SCHEMA_KEYS = frozenset(
    {"minLength", "maxLength", "minItems", "maxItems", "minimum", "maximum", "multipleOf"}
)
_SECRET_PATTERNS = (
    re.compile(r"Bearer\s+\S+", re.IGNORECASE),
    re.compile(r"eyJ[\w-]+\.[\w-]+\.[\w-]+"),
    re.compile(r"sk-[A-Za-z0-9_-]{8,}"),
)


def _supported_schema(node: Any) -> Any:
    if isinstance(node, dict):
        return {
            key: _supported_schema(value)
            for key, value in node.items()
            if key not in _UNSUPPORTED_SCHEMA_KEYS
        }
    if isinstance(node, list):
        return [_supported_schema(value) for value in node]
    return node


def _ant_env() -> dict[str, str]:
    """The environment for `ant`: API key variables are removed so ant uses the sign-in profile."""
    return {name: value for name, value in os.environ.items() if name not in _CREDENTIAL_ENV}


def _access_token(timeout: float) -> str:
    """Return a fresh sign-in access token from `ant`, waiting at most timeout seconds."""
    try:
        proc = subprocess.run(
            ["ant", "auth", "print-credentials", "--access-token"],
            env=_ant_env(),
            stdin=subprocess.DEVNULL,
            capture_output=True,
            text=True,
            timeout=timeout,
            check=False,
        )
    except FileNotFoundError as exc:
        raise ValueError("Claude sign-in: the ant CLI was not found on PATH") from exc
    except subprocess.TimeoutExpired as exc:
        raise ValueError("Claude sign-in: ant auth print-credentials timed out") from exc
    if proc.returncode != 0:
        raise ValueError(
            f"Claude sign-in: ant auth print-credentials failed ({proc.returncode}); run ant auth login"
        )
    token = proc.stdout.strip()
    if not re.fullmatch(r"[\x21-\x7e]+", token):
        raise ValueError("Claude sign-in: ant printed no usable access token; run ant auth login")
    return token


def _signed_in(status_output: str) -> bool:
    """True when a row of the Credentials block of `ant auth status` starts with (active); the block ends at a blank line."""
    in_block = False
    for line in status_output.splitlines():
        if not line.strip():
            in_block = False
        elif re.match(r"\s*Credentials\b", line):
            in_block = True
        elif in_block and line.strip().startswith("(active)"):
            return True
    return False


_STATUS_SECONDS = 60.0  # system.status is polled, and each check runs ant twice
_status_cache: tuple[float, dict] | None = None


def claude_status() -> dict:
    """Report whether Claude is ready, from a check at most _STATUS_SECONDS old."""
    global _status_cache
    now = time.monotonic()
    if _status_cache is None or now - _status_cache[0] >= _STATUS_SECONDS:
        _status_cache = (now, _check_status())
    return _status_cache[1]


def _check_status() -> dict:
    """Report whether `ant` is installed and signed in for the Claude backend; never raises."""
    status = {
        "installed": False,
        "signedIn": False,
        "model": MODEL,
        "detail": "ant is not installed",
    }
    try:
        if shutil.which("ant") is None:
            return status
        status.update(installed=True, detail="Not signed in: run Sign In to Claude")
        proc = subprocess.run(
            ["ant", "auth", "status"],
            env=_ant_env(),
            stdin=subprocess.DEVNULL,
            capture_output=True,
            text=True,
            errors="replace",
            timeout=_ANT_TIMEOUT_SECONDS,
            check=False,
        )
        if _signed_in(proc.stdout):
            status.update(signedIn=True, detail="Signed in to Claude")
    except (OSError, subprocess.SubprocessError, ValueError):
        status["installed"] = True
        status["detail"] = "Could not check the Claude sign-in: ant auth status failed"
    return status


def _redact(text: str, token: str | None) -> str:
    if token:
        text = text.replace(token, "[redacted]")
    for pattern in _SECRET_PATTERNS:
        text = pattern.sub("[redacted]", text)
    return text[:_ERROR_LIMIT]


def _answer(message: anthropic.types.Message) -> str:
    """Return the first text block, the one that carries the JSON answer."""
    for block in message.content:
        if block.type == "text":
            if len(block.text.encode("utf-8")) > OUTPUT_LIMIT:
                raise ValueError("agent response exceeds size limit")
            return block.text
    raise ValueError("response must contain a text block")


def _stop_error(message: anthropic.types.Message) -> ValueError:
    if message.stop_reason == "refusal":
        category = message.stop_details.category if message.stop_details else None
        return ValueError(f"refusal: {category or 'none'}")
    if message.stop_reason == "max_tokens":
        return ValueError("output limit reached")
    return ValueError(f"response stopped without end_turn: {message.stop_reason}")


def _retryable(exc: anthropic.APIError) -> bool:
    if isinstance(exc, anthropic.APIConnectionError):
        return True
    return isinstance(exc, anthropic.APIStatusError) and (
        exc.status_code == 429 or exc.status_code >= 500
    )


def _retry_delay(attempt: int, exc: anthropic.APIError) -> float:
    """Honor a numeric retry-after up to a minute, else back off exponentially with jitter."""
    header = (
        exc.response.headers.get("retry-after")
        if isinstance(exc, anthropic.APIStatusError)
        else None
    )
    if header is not None:
        try:
            return max(0.0, min(float(header), _RETRY_AFTER_LIMIT))
        except ValueError:
            pass
    return min(30.0, 2.0**attempt) * random.uniform(0.5, 1.0)


def _partial_usage(stream: MessageStream) -> dict:
    """Usage of a stream that received message_start but no final message: billed, and incomplete."""
    return stream.current_message_snapshot.usage.model_dump(mode="json")


class _Cancelled(RuntimeError):
    """The call was cut short by cancel_all, not by an error of its own."""


class _Unmetered(ValueError):
    """A final message arrived, but its billed usage cannot be read or priced at the pinned rates."""


class ClaudeAgent:
    def __init__(self, effort: Effort = "xhigh") -> None:
        if effort not in EFFORTS:
            raise ValueError(f"unsupported Claude effort: {effort}")
        self.effort: Effort = effort
        self._lock = threading.Lock()
        self._streams: set[MessageStream] = set()
        # shortcut: the flag is never cleared, so a reused agent stays cancelled; clear it per run if agents are reused.
        self._cancelled = threading.Event()

    def cancel_all(self) -> None:
        self._cancelled.set()
        with self._lock:
            streams = list(self._streams)
        for stream in streams:
            # Closing an fd does not wake a read blocked in another thread; shutting the socket down does.
            network = stream.response.extensions.get("network_stream")
            sock = network.get_extra_info("socket") if network is not None else None
            if isinstance(sock, socket.socket):
                with contextlib.suppress(OSError):
                    sock.shutdown(socket.SHUT_RDWR)

    def run(self, prompt: str, schema: dict, *, timeout_seconds: int) -> dict:
        deadline = time.monotonic() + timeout_seconds
        token: str | None = None
        usage: dict | None = None
        state: dict[str, Any] = {}
        try:
            if self._cancelled.is_set():
                raise _Cancelled("operation cancelled")
            remaining = deadline - time.monotonic()
            if remaining <= 0:
                raise TimeoutError("Claude request timed out")
            token = _access_token(min(_ANT_TIMEOUT_SECONDS, remaining))
            message, request_id = self._send(token, prompt, schema, deadline, state)
            usage = message.usage.model_dump(mode="json")
            try:  # billed, but not at the pinned model or with a usage that can be priced: never price it as Haiku 5.5
                if (
                    message.stop_reason is None
                ):  # the stream ended before message_delta, so its usage is partial
                    raise ValueError("stream ended before the final message")
                claude_units(usage)
                if message.model != MODEL:
                    raise ValueError(
                        f"response model {message.model!r} does not match pinned model {MODEL}"
                    )
            except ValueError as exc:
                raise _Unmetered(str(exc)) from exc
            if message.stop_reason != "end_turn":
                raise _stop_error(message)
            answer = _answer(message)
            session_id = message.id
            if not session_id:
                raise ValueError("response identity is required")
            event = {
                "type": "message.completed",
                "message_id": session_id,
                "model": message.model,
                "effort": self.effort,
                "stop_reason": message.stop_reason,
                "usage": usage,
                "request_id": request_id,
            }
            if self._cancelled.is_set():
                raise _Cancelled("operation cancelled")
            return {
                "status": "succeeded",
                "answer": answer,
                "events": [event],
                "session_id": session_id,
                "model": MODEL,
                "backend": "claude",
            }
        except (
            anthropic.APIError,
            httpx2.HTTPError,
            OSError,
            RuntimeError,
            TimeoutError,
            ValueError,
            TypeError,
            KeyError,
            AttributeError,
        ) as exc:
            # Only a call cut short by cancel_all is cancelled; any other error keeps its real message.
            cancelled = isinstance(exc, _Cancelled) or (
                self._cancelled.is_set()
                and isinstance(exc, (anthropic.APIConnectionError, httpx2.HTTPError, OSError))
            )
            # A final message received before the failure is billed; its usage is kept for metering.
            failure = {
                "status": "failed",
                "error": _redact(str(exc), token),
                "events": [],
                "session_id": None,
                "model": MODEL,
                "backend": "claude",
                "usage": usage,
            }
            if (
                usage is None and state.get("sent")
            ):  # the request was sent: billed unless proven otherwise, with no final message to price
                failure["usage_unknown"] = True
                if state.get("started"):  # message_start arrived: its partial usage is billed
                    failure["usage"] = _partial_usage(state["stream"])
            if cancelled:
                failure["cancelled"] = True
            if isinstance(exc, _Unmetered):
                failure["usage_unknown"] = True
            return failure

    def _send(
        self, token: str, prompt: str, schema: dict, deadline: float, state: dict[str, Any]
    ) -> tuple[anthropic.types.Message, str | None]:
        # shortcut: the SDK still reads ANTHROPIC_CUSTOM_HEADERS, ANTHROPIC_LOG and ANTHROPIC_WEBHOOK_SIGNING_KEY from the environment; an Authorization line in ANTHROPIC_CUSTOM_HEADERS replaces the bearer token, so the API rejects the call (the token stays in that one header, sent only to the configured host). Upgrade by passing extra_headers per request if that variable can come from untrusted input.
        # Explicit auth_token and base_url stop the SDK reading ANTHROPIC_API_KEY, ANTHROPIC_AUTH_TOKEN and ANTHROPIC_BASE_URL.
        # max_retries=0: the SDK would sleep through an uncapped retry-after outside cancel_all, so _send retries itself.
        with anthropic.Anthropic(auth_token=token, base_url=_BASE_URL, max_retries=0) as client:
            for attempt in range(_MAX_ATTEMPTS):
                if self._cancelled.is_set():
                    raise _Cancelled("operation cancelled")
                remaining = deadline - time.monotonic()
                if remaining <= 0:
                    raise TimeoutError("Claude request timed out")
                try:
                    return self._stream(
                        client.with_options(timeout=remaining), prompt, schema, state
                    )
                except (anthropic.APIConnectionError, anthropic.APIStatusError) as exc:
                    if self._cancelled.is_set():
                        raise _Cancelled("operation cancelled") from exc
                    if state.get("started") or attempt == _MAX_ATTEMPTS - 1 or not _retryable(exc):
                        raise
                    self._pause(_retry_delay(attempt, exc), deadline)
        raise RuntimeError("Claude retry limit reached")

    def _stream(
        self, client: anthropic.Anthropic, prompt: str, schema: dict, state: dict[str, Any]
    ) -> tuple[anthropic.types.Message, str | None]:
        with client.messages.stream(
            model=MODEL,
            max_tokens=MAX_TOKENS,
            messages=[{"role": "user", "content": prompt}],
            thinking={"type": "adaptive"},
            output_config={
                "effort": self.effort,
                "format": {"type": "json_schema", "schema": _supported_schema(schema)},
            },
        ) as stream:
            state.update(stream=stream, sent=True)  # entering the stream sent the request
            with self._lock:
                self._streams.add(stream)
            try:
                # A cancel during the request finds no open stream to close, so re-check once it is open.
                if self._cancelled.is_set():
                    raise _Cancelled("operation cancelled")
                for event in stream:
                    if (
                        event.type == "message_start"
                    ):  # billed from here on: a failure is never retried
                        state["started"] = True
                try:
                    message = stream.get_final_message()
                except (
                    AssertionError
                ) as exc:  # the SDK asserts message_start arrived; a cut stream has no message
                    if self._cancelled.is_set():
                        raise _Cancelled("operation cancelled") from exc
                    raise ValueError("stream ended before message_start") from exc
                # cancel_all's shutdown reads as a clean end of stream: check again before trusting the message.
                if self._cancelled.is_set():
                    raise _Cancelled("operation cancelled")
                return message, stream.request_id
            finally:
                with self._lock:
                    self._streams.discard(stream)

    def _pause(self, delay: float, deadline: float) -> None:
        if time.monotonic() + delay >= deadline:
            raise TimeoutError("Claude retry exceeds the remaining time")
        if self._cancelled.wait(delay):
            raise _Cancelled("operation cancelled")
