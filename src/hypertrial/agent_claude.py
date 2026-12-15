"""Direct Anthropic Messages API backend: one structured-output call per prompt, with no tools offered.

The caller validates the returned JSON against its own schema.
"""

import contextlib
import random
import re
import socket
import threading
import time
from typing import Any, Literal

import anthropic
import httpx2
from anthropic.lib.credentials import CredentialsFile
from anthropic.lib.streaming import MessageStream

from . import keychain
from .pricing import claude_units
from .runtime import OUTPUT_LIMIT

MODELS = {
    "claude-haiku-5-5": "Haiku 5.5",
    "claude-sonnet-5-5": "Sonnet 5.5",
    "claude-opus-5-5": "Opus 5.5",
}  # model ID -> label; the caller always names the model it wants
_BASE_URL = "https://api.anthropic.com"  # tests monkeypatch this
Effort = Literal["low", "medium", "high", "xhigh", "max"]  # what output_config.effort accepts
_MAX_ATTEMPTS = 4  # only 429, 5xx and connection errors retry; billing and other 4xx do not
_RETRY_AFTER_LIMIT = 60.0
_ERROR_LIMIT = 500
# Structured outputs reject these keywords; the caller's own validation still checks the answer.
_UNSUPPORTED_SCHEMA_KEYS = frozenset(
    {"minLength", "maxLength", "minItems", "maxItems", "minimum", "maximum", "multipleOf"}
)
_SECRET_PATTERNS = (
    re.compile(r"Bearer\s+\S+", re.IGNORECASE),
    re.compile(r"eyJ[\w-]+\.[\w-]+\.[\w-]+"),
    re.compile(r"sk-ant-[A-Za-z0-9_-]+"),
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


def claude_status() -> dict:
    """Whether a Keychain key or an `ant` sign-in is present. It reads local files only: no network call, never raises."""
    status = keychain.status(keychain.ANTHROPIC)
    if "error" in status:
        return _status(False, status["error"])
    if status["present"]:
        return _status(True, "Claude API key is set")
    if _sign_in() is not None:
        return _status(True, "Signed in with ant")
    return _status(False, NO_KEY)


def _status(ready: bool, detail: str) -> dict:
    return {
        "ready": ready,
        "detail": detail,
        "models": [{"id": model, "label": label} for model, label in MODELS.items()],
    }


NO_KEY = "No Claude sign-in or API key: run ant auth login, or add an API key in Settings"  # the hold names the Settings page when this is the failure


def _api_key() -> str | None:
    """The key is read from the Keychain once per ClaudeAgent, and again after its key is refused; environment variables are never a source of it."""
    return keychain.read(keychain.ANTHROPIC)


def _sign_in() -> CredentialsFile | None:
    """The active `ant` sign-in profile, if its config file exists. The SDK resolves the path; no credential is read here."""
    try:
        profile = CredentialsFile()
        return profile if profile.config_path.is_file() else None
    except (anthropic.AnthropicError, OSError):
        return None


def _redact(text: str, key: str | None) -> str:
    if key:
        text = text.replace(key, "[redacted]")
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


def _stop_error(message: anthropic.types.Message, max_tokens: int) -> ValueError:
    if message.stop_reason == "refusal":
        # No server-side model fallback: the audit records which model produced each artifact, so a refusal stays a failure.
        category = message.stop_details.category if message.stop_details else None
        return ValueError(f"Claude refused the request ({category or 'no category given'})")
    if message.stop_reason == "max_tokens":
        return _OutOfTokens(f"The output limit of {max_tokens} tokens was reached")
    return ValueError(f"response stopped without end_turn: {message.stop_reason}")


def _connect_failed(exc: anthropic.APIConnectionError) -> bool:
    """True only for a failure to connect: the request was never written. Any other connection error may have been sent."""
    return isinstance(exc.__cause__, (httpx2.ConnectError, httpx2.ConnectTimeout))


def _retryable(exc: anthropic.APIError) -> bool:
    """Only failures that are provably unbilled: a connect failure, or a 429 or 5xx answered before any message started."""
    if isinstance(exc, anthropic.APIConnectionError):
        return _connect_failed(exc)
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


def _client(key: str | None) -> anthropic.Anthropic:
    """A client for the Keychain key, else for the `ant` sign-in. Each path stops the SDK reading the environment's credentials."""
    if key is not None:
        # An explicit api_key and base_url stop the SDK reading ANTHROPIC_API_KEY, ANTHROPIC_AUTH_TOKEN and ANTHROPIC_BASE_URL.
        # The key is a client default, so it is the header an env X-Api-Key cannot replace and no per-request log carries it.
        return anthropic.Anthropic(
            api_key=key,
            base_url=_BASE_URL,
            max_retries=0,
            default_headers={"X-Api-Key": key},
        )
    sign_in = _sign_in()
    if sign_in is None:
        raise ValueError(NO_KEY)
    # An explicit credentials provider is a total credential argument, so the SDK reads no environment credential.
    # The SDK refreshes the sign-in token itself. Its token exchange uses _BASE_URL unless the profile file names a base_url.
    return anthropic.Anthropic(
        credentials=sign_in,
        base_url=_BASE_URL,
        max_retries=0,
        default_headers=sign_in.extra_headers(),
    )


class _Cancelled(RuntimeError):
    """The call was cut short by cancel_all, not by an error of its own."""


class _Unmetered(ValueError):
    """A final message arrived, but its billed usage cannot be read or priced at the pinned rates."""


class _OutOfTokens(ValueError):
    """The answer, thinking included, reached the output limit."""


class ClaudeAgent:
    def __init__(self, model: str) -> None:
        if model not in MODELS:
            raise ValueError(f"unsupported Claude model: {model}")
        self.model = model
        self._lock = threading.Lock()
        self._streams: set[MessageStream] = set()
        # shortcut: the flag is never cleared, so a reused agent stays cancelled; clear it per run if agents are reused.
        self._cancelled = threading.Event()
        # Guards the key and client below. Separate from _lock, which cancel_all takes while a Keychain read may be blocked.
        self._client_lock = threading.Lock()
        self._key: str | None = None
        self._client: anthropic.Anthropic | None = None

    def _connection(self) -> tuple[str | None, anthropic.Anthropic]:
        """The key and client of the first call, reused by every later call until the key is refused."""
        with self._client_lock:
            if self._client is None:
                key = _api_key()
                # Raises without a key or sign-in; nothing is kept, so the next call tries again.
                self._client = _client(key)
                self._key = key
            return self._key, self._client

    def _forget(self, refused: anthropic.Anthropic | None) -> None:
        """Drop the client whose key was refused, so the next call reads the Keychain again. A client another call has
        already renewed is kept. The refused one is not closed: a call that overlaps this one may still be using it."""
        with self._client_lock:
            if self._client is refused:
                self._key, self._client = None, None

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

    def run(
        self,
        system: str,
        prompt: str,
        schema: dict,
        *,
        timeout_seconds: int,
        max_tokens: int,
        effort: Effort,
    ) -> dict:
        # max_tokens bounds the output, thinking included: 64000 ran out during thinking in a live audit.
        deadline = (
            time.monotonic() + timeout_seconds
        )  # a total bound: _stream checks it before every event
        key: str | None = None
        client: anthropic.Anthropic | None = None
        usage: dict | None = None
        state: dict[str, Any] = {}
        try:
            if self._cancelled.is_set():
                raise _Cancelled("operation cancelled")
            key, client = self._connection()
            try:
                message, request_id = self._send(
                    client, system, prompt, schema, max_tokens, effort, deadline, state
                )
            except anthropic.AuthenticationError:
                # A key rotated in Settings since it was read is picked up here, and this call retried once with it. A 401 is
                # answered before any message starts, so the retry is unbilled. The same key, or a refusal again, fails.
                self._forget(client)
                if state.get("started"):
                    raise
                fresh, client = self._connection()
                if fresh == key:
                    raise
                key = fresh
                message, request_id = self._send(
                    client, system, prompt, schema, max_tokens, effort, deadline, state
                )
            usage = message.usage.model_dump(mode="json")
            try:  # billed, but not at the pinned model or with a usage that can be priced: never price it as another model
                if (
                    message.stop_reason is None
                ):  # the stream ended before message_delta, so its usage is partial
                    raise ValueError("stream ended before the final message")
                claude_units(self.model, usage)
                if message.model != self.model:
                    raise ValueError(
                        f"response model {message.model!r} does not match requested model {self.model}"
                    )
            except ValueError as exc:
                raise _Unmetered(str(exc)) from exc
            if message.stop_reason != "end_turn":
                raise _stop_error(message, max_tokens)
            answer = _answer(message)
            session_id = message.id
            if not session_id:
                raise ValueError("response identity is required")
            event = {
                "type": "message.completed",
                "message_id": session_id,
                "model": message.model,
                "effort": effort,
                "stop_reason": message.stop_reason,
                "usage": usage,
                "request_id": request_id,
                # Seconds from just before this attempt's request to its first content delta of any kind; None if none came.
                "first_delta_seconds": state.get("first_delta_seconds"),
            }
            if self._cancelled.is_set():
                raise _Cancelled("operation cancelled")
            return {
                "status": "succeeded",
                "answer": answer,
                "events": [event],
                "session_id": session_id,
                "model": self.model,
                "backend": "claude",
            }
        except (
            anthropic.AnthropicError,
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
                "error": _redact(str(exc), key),
                "events": [],
                "session_id": None,
                "model": self.model,
                "backend": "claude",
                "usage": usage,
                "first_delta_seconds": state.get("first_delta_seconds"),
            }
            if (
                usage is None and state.get("attempt_sent")
            ):  # the request was sent: billed unless proven otherwise, with no final message to price
                failure["usage_unknown"] = True
                if state.get("started"):  # message_start arrived: its partial usage is billed
                    failure["usage"] = _partial_usage(state["stream"])
            if isinstance(exc, anthropic.AuthenticationError):
                failure["credential_rejected"] = True  # the fix is in Settings, not a resume
                self._forget(client)
            if cancelled:
                failure["cancelled"] = True
            if isinstance(exc, _Unmetered):
                failure["usage_unknown"] = True
            if isinstance(exc, _OutOfTokens):
                failure["out_of_tokens"] = True
            return failure

    def _send(
        self,
        client: anthropic.Anthropic,
        system: str,
        prompt: str,
        schema: dict,
        max_tokens: int,
        effort: Effort,
        deadline: float,
        state: dict[str, Any],
    ) -> tuple[anthropic.types.Message, str | None]:
        # shortcut: the SDK still reads ANTHROPIC_CUSTOM_HEADERS, ANTHROPIC_LOG and ANTHROPIC_WEBHOOK_SIGNING_KEY from the environment; other headers from it go out with every request. Upgrade by passing extra_headers per request if that variable can come from untrusted input.
        # max_retries=0: the SDK would sleep through an uncapped retry-after outside cancel_all, so _send retries itself.
        for attempt in range(_MAX_ATTEMPTS):
            state["attempt_sent"] = False
            if self._cancelled.is_set():
                raise _Cancelled("operation cancelled")
            remaining = deadline - time.monotonic()
            if remaining <= 0:
                raise TimeoutError("The Claude call timed out")
            try:
                return self._stream(
                    client.with_options(timeout=remaining),
                    system,
                    prompt,
                    schema,
                    max_tokens,
                    effort,
                    deadline,
                    state,
                )
            except (anthropic.APIConnectionError, anthropic.APIStatusError) as exc:
                if self._cancelled.is_set():
                    raise _Cancelled("operation cancelled") from exc
                if isinstance(exc, anthropic.APIConnectionError) and not _connect_failed(exc):
                    state["attempt_sent"] = (
                        True  # the request may have been written: billed unless proven otherwise
                    )
                # Retried only when provably unbilled. Any other failure after the request was sent is the call's outcome.
                if state.get("started") or attempt == _MAX_ATTEMPTS - 1 or not _retryable(exc):
                    raise
                self._pause(_retry_delay(attempt, exc), deadline)
        raise RuntimeError("Claude retry limit reached")

    def _stream(
        self,
        client: anthropic.Anthropic,
        system: str,
        prompt: str,
        schema: dict,
        max_tokens: int,
        effort: Effort,
        deadline: float,
        state: dict[str, Any],
    ) -> tuple[anthropic.types.Message, str | None]:
        started = time.monotonic()
        with client.messages.stream(
            model=self.model,
            max_tokens=max_tokens,
            system=system,
            messages=[{"role": "user", "content": prompt}],
            thinking={"type": "adaptive"},
            output_config={
                "effort": effort,
                "format": {"type": "json_schema", "schema": _supported_schema(schema)},
            },
        ) as stream:
            # Entering the stream sent the request. A retry is a new attempt, so its first-delta time starts again.
            state.update(stream=stream, attempt_sent=True, first_delta_seconds=None)
            with self._lock:
                self._streams.add(stream)
            try:
                # A cancel during the request finds no open stream to close, so re-check once it is open.
                if self._cancelled.is_set():
                    raise _Cancelled("operation cancelled")
                for event in stream:
                    # The per-read timeout does not bound a stream that trickles events: the deadline does.
                    if time.monotonic() >= deadline:
                        raise TimeoutError("The Claude call timed out")
                    if self._cancelled.is_set():
                        raise _Cancelled("operation cancelled")
                    if (
                        event.type == "message_start"
                    ):  # billed from here on: a failure is never retried
                        state["started"] = True
                    # The first content delta of any kind: with adaptive thinking, usually a thinking delta.
                    if event.type == "content_block_delta" and state["first_delta_seconds"] is None:
                        state["first_delta_seconds"] = time.monotonic() - started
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
