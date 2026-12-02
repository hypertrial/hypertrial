"""Direct OpenAI Responses API backend for autonomous agent jobs.

The request carries only the job prompt and the strict output schema; no tools are
offered. Mentat validates the returned structure and applies any changes itself.
"""

import http.client
import json
import os
import random
import re
import socket
import ssl
import stat
import threading
import time
from importlib.metadata import PackageNotFoundError, version
from pathlib import Path
from typing import Any

from .autonomy import MODEL
from .autonomy_runtime import (
    AGENT_SCHEMA,
    OUTPUT_LIMIT,
    accept_answer,
    prepare_output_dir,
    validate_job,
)

_HOST = "api.openai.com"
_PATH = "/v1/responses"
_KEY_ENV = "OPENAI_API_KEY"
_MAX_ATTEMPTS = 4
_BILLING_CODES = {"insufficient_quota", "credit_balance_exhausted"}
_QUOTA_SUFFIXES = ("_spend_limit_exceeded", "_usage_limit_exceeded")
UNVERIFIED = "unverified"
_CONNECT_SECONDS = 30  # bounds the TCP connect and TLS handshake; DNS resolution in getaddrinfo is not bounded by it
_KEY_PATTERN = re.compile(r"sk-[A-Za-z0-9_-]{8,}")


def key_file() -> Path:
    return Path(os.environ.get("MENTAT_OPENAI_ENV_FILE") or "~/.config/mentat/openai.env").expanduser()


def _read_key_file(path: Path) -> str | None:
    try:
        fd = os.open(path, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK)  # a FIFO must not block the open
    except FileNotFoundError:
        return None
    except OSError as exc:
        raise ValueError(f"cannot open OpenAI key file {path}: {exc.strerror}") from exc
    with os.fdopen(fd, "rb") as stream:
        info = os.fstat(stream.fileno())
        if not stat.S_ISREG(info.st_mode) or info.st_uid != os.getuid() or info.st_mode & 0o077:
            raise ValueError(f"OpenAI key file {path} must be a regular file owned by you with no group or other permissions (chmod 600)")
        text = stream.read(65536).decode("utf-8", "replace")
    for line in text.splitlines():
        match = re.fullmatch(r"OPENAI_API_KEY=(['\"]?)(\S+)\1", line.strip())
        if match:
            return match.group(2)
    return None


def _checked_key(key: str, source: str) -> tuple[str, str]:
    if not re.fullmatch(r"[\x21-\x7e]+", key):
        raise ValueError(f"OpenAI API key from {source} contains characters that are not allowed in a request header")
    return key, source


def _api_key() -> tuple[str, str]:
    """Return the key and its source, `env` or `file`; the value is never logged."""
    key = os.environ.get(_KEY_ENV, "").strip()
    if key:
        return _checked_key(key, "env")
    path = key_file()
    key = _read_key_file(path)
    if key:
        return _checked_key(key, "file")
    raise ValueError(f"no OpenAI API key: set {_KEY_ENV} in the environment or add {_KEY_ENV}=... to {path}")


def key_status() -> dict:
    """Report key presence and source for diagnostics without reading the value out."""
    try:
        return {"present": True, "source": _api_key()[1]}
    except (OSError, ValueError) as exc:
        return {"present": False, "source": None, "error": _redact(str(exc))}


def _redact(text: str, key: str | None = None) -> str:
    if key:
        text = text.replace(key, "[redacted]")
    return _KEY_PATTERN.sub("[redacted]", text)


def _connection(timeout: float) -> http.client.HTTPSConnection:
    return http.client.HTTPSConnection(_HOST, timeout=timeout, context=ssl.create_default_context())


def _delay(attempt: int, retry_after: str | None) -> float:
    if retry_after is not None:
        try:
            return max(0.0, min(float(retry_after), 60.0))
        except ValueError:
            pass
    return min(30.0, 2.0 ** attempt) * random.uniform(0.5, 1.0)


def _output_text(response: dict) -> str:
    status = response.get("status")
    if status != "completed":
        detail = response.get("incomplete_details") or response.get("error") or {}
        detail = detail if isinstance(detail, dict) else {}
        raise ValueError(f"response {status}: {detail.get('reason') or detail.get('code') or detail.get('message') or 'no detail'}")
    texts = []
    for item in response.get("output") or []:
        if not isinstance(item, dict) or item.get("type") != "message":
            continue
        for part in item.get("content") or []:
            if not isinstance(part, dict):
                continue
            if part.get("type") == "refusal":
                raise ValueError("model refused the request")
            if part.get("type") == "output_text" and isinstance(part.get("text"), str):
                texts.append(part["text"])
    if len(texts) != 1:
        raise ValueError("response must contain exactly one output text")
    return texts[0]


def _checked_model(response: dict) -> str:
    model = response.get("model")
    if not isinstance(model, str) or not re.fullmatch(re.escape(MODEL) + r"(-\d{4}-\d{2}-\d{2})?", model):
        raise ValueError(f"response model {model!r} does not match pinned model {MODEL}")
    return model


def _echoed_settings(response: dict) -> tuple[Any, Any]:
    """Return the echoed reasoning effort and store; fail if either differs from the request."""
    reasoning = response.get("reasoning")
    effort = reasoning.get("effort", UNVERIFIED) if isinstance(reasoning, dict) else UNVERIFIED
    store = response.get("store", UNVERIFIED)
    if (effort != "high" and effort != UNVERIFIED) or (store is not False and store != UNVERIFIED):
        raise ValueError("response did not confirm the requested reasoning effort and store settings")
    return effort, store


def _user_agent() -> str:
    try:
        return f"mentat/{version('hypertrial-mentat')}"
    except PackageNotFoundError:
        return "mentat"


def _write_private(output_dir: Path, files: dict[str, str]) -> None:
    for name, data in files.items():
        fd = os.open(output_dir / name, os.O_WRONLY | os.O_CREAT | os.O_TRUNC | os.O_NOFOLLOW, 0o600)
        with os.fdopen(fd, "w", encoding="utf-8") as stream:
            os.fchmod(stream.fileno(), 0o600)
            stream.write(data)


class _Cancelled(RuntimeError):
    """The call was cut short by cancel_all, not by an error of its own."""


class _Unmetered(ValueError):
    """A 200 response arrived, but its billed usage cannot be read or priced at the pinned rates."""


class ResponsesAgent:
    def __init__(self) -> None:
        self._lock = threading.Lock()
        self._connections: set[http.client.HTTPSConnection] = set()
        # shortcut: the flag is never cleared, so a reused agent stays cancelled; clear it per run if agents are reused.
        self._cancelled = threading.Event()

    def cancel_all(self) -> None:
        self._cancelled.set()
        with self._lock:
            for conn in self._connections:
                sock = conn.sock
                if sock is not None:
                    try:
                        sock.shutdown(socket.SHUT_RDWR)
                        sock.close()
                    except OSError:
                        pass

    def run(self, repo: Path, job: dict, output_dir: Path, *, timeout_seconds: int) -> dict:
        payload = validate_job(job, timeout_seconds)
        prepare_output_dir(output_dir)
        deadline = time.monotonic() + timeout_seconds
        key = None
        response: dict = {}
        try:
            key = _api_key()[0]
            response, request_id = self._send(key, payload["prompt"], deadline)
            try:
                model = _checked_model(response)
                effort, store = _echoed_settings(response)
            except ValueError as exc:  # billed, but not at the pinned model or settings: never price it as Terra
                raise _Unmetered(str(exc)) from exc
            result, audit = accept_answer(payload, _output_text(response), output_dir)
            session_id = response.get("id")
            if not isinstance(session_id, str) or not session_id:
                raise ValueError("response identity is required")
            event = {"type": "response.completed", "response_id": session_id, "model": model,
                     "reasoning_effort": effort, "store": store,
                     "usage": response.get("usage"), "request_id": request_id}
            if self._cancelled.is_set():
                raise _Cancelled("operation cancelled")
            _write_private(output_dir, {"responses-events.jsonl": json.dumps(event, sort_keys=True) + "\n",
                                        "responses-result.json": json.dumps(result, sort_keys=True)})
            return {"status": "succeeded", "result": result, "events": [event], "session_id": session_id,
                    "model": model, "backend": "responses", **audit}
        except (OSError, RuntimeError, TimeoutError, ValueError, TypeError, KeyError, AttributeError, http.client.HTTPException) as exc:
            # Only a call cut short by cancel_all is cancelled; any other error keeps its real message.
            cancelled = isinstance(exc, _Cancelled) or (
                self._cancelled.is_set() and isinstance(exc, (OSError, http.client.HTTPException)))
            # A response received before the failure is billed; its usage is kept for metering.
            failure = {"status": "failed", "error": _redact(str(exc), key), "events": [], "session_id": None,
                       "model": MODEL, "backend": "responses", "usage": response.get("usage")}
            if cancelled:
                failure["cancelled"] = True
            if isinstance(exc, _Unmetered):  # a 200 was received, so the spend is billed but unreadable
                failure["usage_unknown"] = True
            elif response and not isinstance(response.get("usage"), dict):  # a 200 without usage is billed, not free
                failure["usage_unknown"] = True
            return failure

    def _send(self, key: str, prompt: str, deadline: float) -> tuple[dict, str | None]:
        body = json.dumps({
            "model": MODEL, "input": prompt, "reasoning": {"effort": "high"}, "store": False,
            "text": {"format": {"type": "json_schema", "name": "mentat_agent_result", "schema": AGENT_SCHEMA, "strict": True}},
        }).encode("utf-8")
        headers = {"Authorization": f"Bearer {key}", "Content-Type": "application/json", "User-Agent": _user_agent()}
        for attempt in range(_MAX_ATTEMPTS):
            try:
                status, request_id, retry_after, raw = self._exchange(body, headers, deadline)
            except ConnectionResetError:
                # shortcut: a reset after the request was sent may hide a billed response that is not metered; upgrade if the API reports usage for it.
                if attempt == _MAX_ATTEMPTS - 1:
                    raise
                self._pause(_delay(attempt, None), deadline)
                continue
            if status == 200:
                try:
                    response = json.loads(raw)
                except ValueError as exc:
                    raise _Unmetered("invalid OpenAI response") from exc
                if not isinstance(response, dict):
                    raise _Unmetered("invalid OpenAI response")
                return response, request_id
            try:
                parsed = json.loads(raw)
                error = parsed.get("error") if isinstance(parsed, dict) else None
            except ValueError:
                error = None
            if not isinstance(error, dict):
                error = {}
            code, kind = str(error.get("code") or ""), str(error.get("type") or "")
            # Any quota or billing signal stops retries; only plain rate limits and overload retry.
            quota = any(value in _BILLING_CODES or value.endswith(_QUOTA_SUFFIXES) or "quota" in value
                        for value in (code, kind))
            if status in (429, 503) and not quota and attempt < _MAX_ATTEMPTS - 1:
                self._pause(_delay(attempt, retry_after), deadline)
                continue
            where = f", request {request_id}" if request_id else ""
            message = _redact(str(error.get("message") or ""), key)[:500]
            raise ValueError(f"OpenAI request failed ({status}{where}): {code or 'no error code'} {message}")
        raise RuntimeError("OpenAI retry limit reached")

    def _pause(self, delay: float, deadline: float) -> None:
        if time.monotonic() + delay >= deadline:
            raise TimeoutError("OpenAI retry exceeds the remaining time")
        if self._cancelled.wait(delay):
            raise _Cancelled("operation cancelled")

    def _exchange(self, body: bytes, headers: dict[str, str], deadline: float) -> tuple[int, str | None, str | None, bytes]:
        if self._cancelled.is_set():
            raise _Cancelled("operation cancelled")
        remaining = deadline - time.monotonic()
        if remaining <= 0:
            raise TimeoutError("OpenAI request timed out")
        conn = _connection(min(remaining, _CONNECT_SECONDS))
        with self._lock:
            if self._cancelled.is_set():
                conn.close()
                raise _Cancelled("operation cancelled")
            self._connections.add(conn)
        try:
            conn.connect()
            remaining = deadline - time.monotonic()
            if remaining <= 0:
                raise TimeoutError("OpenAI request timed out")
            conn.sock.settimeout(remaining)  # the connect timeout ends here; reads get the remaining request time
            # A cancel during connect finds no socket to shut down, so re-check once connected.
            if self._cancelled.is_set():
                raise _Cancelled("operation cancelled")
            conn.request("POST", _PATH, body=body, headers=headers)
            response = conn.getresponse()
            try:
                raw = response.read(OUTPUT_LIMIT + 1)
            except (OSError, http.client.HTTPException) as exc:
                if response.status == 200:  # billed and the body is lost; a retry would bill again
                    raise _Unmetered("OpenAI response body could not be read") from exc
                raise
            if len(raw) > OUTPUT_LIMIT:
                if response.status == 200:
                    raise _Unmetered("agent response exceeds size limit")
                raise ValueError("agent response exceeds size limit")
            return response.status, response.getheader("x-request-id"), response.getheader("Retry-After"), raw
        finally:
            with self._lock:
                self._connections.discard(conn)
            conn.close()
