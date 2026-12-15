import json
import socket
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

import pytest

from hypertrial import agent_claude, keychain
from hypertrial.agent_claude import MODELS, NO_KEY, ClaudeAgent
from hypertrial.runtime import OUTPUT_LIMIT

MODEL = "claude-haiku-5-5"
MAX_TOKENS = 128000
KEY = "sk-ant-test-1234567890abcdef"
SIGN_IN_TOKEN = "sk-ant-oat01-signed-in-1234567890abcdef"

SCHEMA = {
    "type": "object",
    "properties": {
        "findings": {"type": "array", "maxItems": 3, "items": {"type": "string", "minLength": 1}}
    },
    "required": ["findings"],
    "additionalProperties": False,
}

RESULT = {"findings": ["ok"]}
RESULT_TEXT = json.dumps(RESULT)
BASE_USAGE = {
    "input_tokens": 3,
    "output_tokens": 4,
    "cache_creation_input_tokens": 0,
    "cache_read_input_tokens": 0,
}


UNSUPPORTED_SCHEMA_KEYS = {
    "minLength",
    "maxLength",
    "minItems",
    "maxItems",
    "minimum",
    "maximum",
    "multipleOf",
}
FORBIDDEN_REQUEST_KEYS = {"temperature", "top_p", "top_k", "budget_tokens", "tool_choice"}


def schema_keys(node):
    if isinstance(node, dict):
        for key, value in node.items():
            yield key
            yield from schema_keys(value)
    elif isinstance(node, list):
        for value in node:
            yield from schema_keys(value)


def sse(*events):
    return "".join(f"event: {name}\ndata: {json.dumps(data)}\n\n" for name, data in events).encode(
        "utf-8"
    )


def message_stream(
    text=RESULT_TEXT, stop_reason="end_turn", model=MODEL, usage=None, stop_details=None
):
    usage = {**BASE_USAGE, **(usage or {})}
    return sse(
        (
            "message_start",
            {
                "type": "message_start",
                "message": {
                    "id": "msg_1",
                    "type": "message",
                    "role": "assistant",
                    "model": model,
                    "content": [],
                    "stop_reason": None,
                    "stop_sequence": None,
                    "usage": usage,
                },
            },
        ),
        (
            "content_block_start",
            {
                "type": "content_block_start",
                "index": 0,
                "content_block": {"type": "text", "text": ""},
            },
        ),
        (
            "content_block_delta",
            {
                "type": "content_block_delta",
                "index": 0,
                "delta": {"type": "text_delta", "text": text},
            },
        ),
        ("content_block_stop", {"type": "content_block_stop", "index": 0}),
        (
            "message_delta",
            {
                "type": "message_delta",
                "delta": {
                    "stop_reason": stop_reason,
                    "stop_sequence": None,
                    "stop_details": stop_details,
                },
                "usage": usage,
            },
        ),
        ("message_stop", {"type": "message_stop"}),
    )


def no_delta_stream():
    """A message whose text arrives in its block start, so no content delta is sent."""
    body = message_stream()
    start, end = body.index(b"event: content_block_delta"), body.index(b"event: content_block_stop")
    return (body[:start] + body[end:]).replace(
        b'"text": ""', b'"text": ' + json.dumps(RESULT_TEXT).encode()
    )


def error_body(kind, message):
    return json.dumps({"type": "error", "error": {"type": kind, "message": message}}).encode(
        "utf-8"
    )


DROP = object()  # reply: close the connection before any response
HANG = object()  # reply: read the request and never answer (until the test ends)


class FakeMessages:
    """A local Messages endpoint: each request pops one scripted reply and is recorded."""

    def __init__(self):
        self.replies = []
        self.requests = []
        self.lock = threading.Lock()
        self.partial_sent = threading.Event()
        self.release = threading.Event()

    def reply(self, body, status=200, headers=None, split=None):
        self.replies.append((status, body, headers or {}, split))


def handler_for(fake):
    class Handler(BaseHTTPRequestHandler):
        def do_POST(self):
            raw = self.rfile.read(int(self.headers.get("Content-Length") or 0))
            with fake.lock:
                fake.requests.append(
                    {
                        "path": self.path,
                        "headers": {k.lower(): v for k, v in self.headers.items()},
                        "body": json.loads(raw),
                    }
                )
                status, body, headers, split = (
                    fake.replies.pop(0)
                    if fake.replies
                    else (500, error_body("api_error", "no scripted reply"), {}, None)
                )
            if body is DROP or body is HANG:
                if body is HANG:
                    fake.release.wait(10)
                self.close_connection = True
                return
            self.send_response(status)
            self.send_header(
                "Content-Type", "text/event-stream" if status == 200 else "application/json"
            )
            self.send_header("request-id", f"req_{len(fake.requests)}")
            for name, value in headers.items():
                self.send_header(name, value)
            self.end_headers()
            try:
                if split is None:
                    self.wfile.write(body)
                    return
                self.wfile.write(body[:split])
                self.wfile.flush()
                fake.partial_sent.set()
                fake.release.wait(10)
                self.wfile.write(body[split:])
            except OSError:
                pass  # the client closed the stream (a cancel)

        def log_message(self, *args):
            pass

    return Handler


@pytest.fixture(autouse=True)
def clean_env(monkeypatch, tmp_path):
    for name in (
        "ANTHROPIC_API_KEY",
        "ANTHROPIC_AUTH_TOKEN",
        "ANTHROPIC_BASE_URL",
        "ANTHROPIC_CUSTOM_HEADERS",
        "ANTHROPIC_PROFILE",
    ):
        monkeypatch.delenv(name, raising=False)
    monkeypatch.setenv("HOME", str(tmp_path / "home"))


@pytest.fixture(autouse=True)
def stored_key(fake_security):
    """The key is in the fake Keychain for every test; a test that needs none deletes it."""
    keychain.store(keychain.ANTHROPIC, KEY)


@pytest.fixture
def sign_in(tmp_path):
    """An `ant` sign-in profile in the test HOME. Its token has no client_id, so the SDK reads it without a refresh grant."""
    root = tmp_path / "home" / ".config" / "anthropic"
    (root / "configs").mkdir(parents=True)
    (root / "credentials").mkdir()
    (root / "configs" / "default.json").write_text(
        json.dumps({"authentication": {"type": "user_oauth"}})
    )
    credentials = root / "credentials" / "default.json"
    credentials.write_text(
        json.dumps({"access_token": SIGN_IN_TOKEN, "expires_at": int(time.time()) + 3600})
    )
    credentials.chmod(0o600)
    return SIGN_IN_TOKEN


@pytest.fixture
def fake_messages(monkeypatch):
    fake = FakeMessages()
    server = ThreadingHTTPServer(("127.0.0.1", 0), handler_for(fake))
    thread = threading.Thread(
        target=server.serve_forever, kwargs={"poll_interval": 0.01}, daemon=True
    )
    thread.start()
    monkeypatch.setattr(agent_claude, "_BASE_URL", f"http://127.0.0.1:{server.server_address[1]}")
    yield fake
    fake.release.set()
    server.shutdown()
    server.server_close()


def run(agent=None, timeout=30, max_tokens=MAX_TOKENS, effort="high"):
    return (agent or ClaudeAgent(MODEL)).run(
        "system",
        "review the source",
        SCHEMA,
        timeout_seconds=timeout,
        max_tokens=max_tokens,
        effort=effort,
    )


def test_one_agent_sends_each_call_at_the_effort_that_call_names(fake_messages):
    agent = ClaudeAgent(MODEL)
    for effort in ("low", "high"):
        fake_messages.reply(message_stream())
        result = run(agent=agent, effort=effort)
        assert result["status"] == "succeeded", result
        assert fake_messages.requests[-1]["body"]["output_config"]["effort"] == effort
        assert result["events"][0]["effort"] == effort


def test_the_model_is_named_by_the_caller_and_others_are_refused():
    with pytest.raises(ValueError, match="unsupported Claude model"):
        ClaudeAgent("claude-sonnet-5")
    with pytest.raises(TypeError):
        ClaudeAgent()  # the caller always names the model


def test_the_three_models_are_offered_with_their_labels():
    assert MODELS == {
        "claude-haiku-5-5": "Haiku 5.5",
        "claude-sonnet-5-5": "Sonnet 5.5",
        "claude-opus-5-5": "Opus 5.5",
    }


@pytest.mark.parametrize("model", list(MODELS))
def test_every_model_gets_the_same_valid_request_shape(fake_messages, model):
    fake_messages.reply(message_stream(model=model))
    result = run(agent=ClaudeAgent(model))
    assert result["status"] == "succeeded", result
    body = fake_messages.requests[0]["body"]
    assert body["model"] == model and result["model"] == model
    assert body["thinking"] == {"type": "adaptive"}
    assert not FORBIDDEN_REQUEST_KEYS & set(body)


def test_success_sends_pinned_request_and_returns_the_answer(fake_messages):
    fake_messages.reply(message_stream())
    result = run(timeout=30, max_tokens=4096)
    assert result["status"] == "succeeded", result
    assert json.loads(result["answer"]) == RESULT
    assert (
        result["session_id"] == "msg_1"
        and result["model"] == MODEL
        and result["backend"] == "claude"
    )
    assert result["events"][0]["stop_reason"] == "end_turn"
    request = fake_messages.requests[0]
    body = request["body"]
    assert request["path"] == "/v1/messages" and body.pop("stream") is True
    assert body == {
        "model": MODEL,
        "max_tokens": 4096,
        "messages": [{"role": "user", "content": "review the source"}],
        "system": "system",
        "thinking": {"type": "adaptive"},
        "output_config": {
            "effort": "high",
            "format": {"type": "json_schema", "schema": agent_claude._supported_schema(SCHEMA)},
        },
    }
    assert not UNSUPPORTED_SCHEMA_KEYS & set(schema_keys(agent_claude._supported_schema(SCHEMA)))
    assert "minLength" in json.dumps(
        SCHEMA
    )  # the caller's schema is unchanged; only the request copy drops keywords
    assert request["headers"]["x-api-key"] == KEY
    assert "authorization" not in request["headers"]
    assert "anthropic-beta" not in request["headers"]
    event = result["events"][0]
    assert event["type"] == "message.completed" and event["message_id"] == "msg_1"
    assert event["model"] == MODEL and event["effort"] == "high" and event["request_id"] == "req_1"


def test_usage_and_first_delta_time_come_back_from_run(fake_messages):
    fake_messages.reply(message_stream(usage={"input_tokens": 11, "output_tokens": 22}))
    event = run()["events"][0]
    assert event["usage"]["input_tokens"] == 11 and event["usage"]["output_tokens"] == 22
    assert isinstance(event["first_delta_seconds"], float) and event["first_delta_seconds"] >= 0


def test_a_call_with_no_delta_reports_no_delta_time(fake_messages):
    fake_messages.reply(no_delta_stream())
    result = run()
    assert result["status"] == "succeeded", result
    assert result["events"][0]["first_delta_seconds"] is None


def test_a_billed_failure_after_deltas_keeps_its_usage_and_timing(fake_messages):
    fake_messages.reply(message_stream(stop_reason="max_tokens", usage={"output_tokens": 22}))
    result = run()
    assert result["status"] == "failed" and result["usage"]["output_tokens"] == 22
    assert isinstance(result["first_delta_seconds"], float)


def test_a_retried_call_reports_the_attempt_that_succeeded(fake_messages):
    fake_messages.reply(error_body("rate_limit_error", "slow down"), 429, {"retry-after": "0.01"})
    fake_messages.reply(message_stream(usage={"input_tokens": 11, "output_tokens": 22}))
    result = run()
    assert result["status"] == "succeeded", result
    assert len(fake_messages.requests) == 2
    event = result["events"][0]
    assert event["usage"]["output_tokens"] == 22
    assert isinstance(event["first_delta_seconds"], float)


def test_key_is_absent_from_the_result(fake_messages):
    fake_messages.reply(message_stream())
    result = run()
    assert KEY not in json.dumps(result)


def test_one_agent_reads_the_key_and_builds_its_client_once(fake_messages, monkeypatch):
    reads, builds = [], []
    read_key, build_client = agent_claude._api_key, agent_claude._client

    def counted_key():
        reads.append(True)
        return read_key()

    def counted_client(key):
        builds.append(key)
        return build_client(key)

    monkeypatch.setattr(agent_claude, "_api_key", counted_key)
    monkeypatch.setattr(agent_claude, "_client", counted_client)
    fake_messages.reply(message_stream())
    fake_messages.reply(message_stream())
    agent = ClaudeAgent(MODEL)
    assert run(agent=agent)["status"] == "succeeded"
    assert run(agent=agent)["status"] == "succeeded"
    assert len(reads) == 1 and builds == [KEY]
    assert len(fake_messages.requests) == 2


ROTATED_KEY = "sk-ant-test-rotated-0123456789abcdef"


def test_a_key_rotated_in_settings_is_read_again_after_it_is_refused(fake_messages):
    agent = ClaudeAgent(MODEL)
    fake_messages.reply(message_stream())
    assert run(agent=agent)["status"] == "succeeded"
    keychain.store(keychain.ANTHROPIC, ROTATED_KEY)
    fake_messages.reply(error_body("authentication_error", "invalid x-api-key"), 401)
    fake_messages.reply(message_stream())
    assert run(agent=agent)["status"] == "succeeded"
    keys = [request["headers"]["x-api-key"] for request in fake_messages.requests]
    assert keys == [KEY, KEY, ROTATED_KEY]


def test_a_refused_key_does_not_cut_a_call_that_overlaps_it(fake_messages):
    agent = ClaudeAgent(MODEL)
    fake_messages.reply(message_stream(), split=200)
    results = []
    slow = threading.Thread(target=lambda: results.append(run(agent=agent)))
    slow.start()
    assert fake_messages.partial_sent.wait(10)
    keychain.store(keychain.ANTHROPIC, ROTATED_KEY)
    fake_messages.reply(error_body("authentication_error", "invalid x-api-key"), 401)
    fake_messages.reply(message_stream())
    assert run(agent=agent)["status"] == "succeeded"
    fake_messages.release.set()
    slow.join(10)
    assert [result["status"] for result in results] == ["succeeded"]


def test_a_late_refusal_of_the_old_key_keeps_the_client_another_call_renewed():
    agent = ClaudeAgent(MODEL)
    _, old = agent._connection()
    keychain.store(keychain.ANTHROPIC, ROTATED_KEY)
    agent._forget(old)
    renewed = agent._connection()
    agent._forget(old)
    assert agent._connection() == renewed and renewed[0] == ROTATED_KEY


def test_a_refused_key_that_is_unchanged_fails_after_one_request(fake_messages):
    fake_messages.reply(error_body("authentication_error", "invalid x-api-key"), 401)
    result = run()
    assert result["status"] == "failed" and result["credential_rejected"] is True
    assert len(fake_messages.requests) == 1


def test_a_rotated_key_that_is_refused_too_fails_after_one_retry(fake_messages):
    agent = ClaudeAgent(MODEL)
    fake_messages.reply(message_stream())
    assert run(agent=agent)["status"] == "succeeded"
    keychain.store(keychain.ANTHROPIC, ROTATED_KEY)
    fake_messages.reply(error_body("authentication_error", "invalid x-api-key"), 401)
    fake_messages.reply(error_body("authentication_error", "invalid x-api-key"), 401)
    result = run(agent=agent)
    assert result["status"] == "failed" and result["credential_rejected"] is True
    keys = [request["headers"]["x-api-key"] for request in fake_messages.requests]
    assert keys == [KEY, KEY, ROTATED_KEY]


@pytest.mark.parametrize("header", ["X-Api-Key", "x-api-key"])
def test_environment_keys_are_neither_sent_nor_read(fake_messages, monkeypatch, header):
    monkeypatch.setenv("ANTHROPIC_API_KEY", "sk-ant-env-should-not-leave-0123456789")
    monkeypatch.setenv("ANTHROPIC_AUTH_TOKEN", "env-token-should-not-leave")
    monkeypatch.setenv("ANTHROPIC_BASE_URL", "http://127.0.0.1:9")
    monkeypatch.setenv("ANTHROPIC_CUSTOM_HEADERS", f"{header}: env-key-should-not-leave")
    fake_messages.reply(message_stream())
    result = run()
    assert result["status"] == "succeeded", result
    headers = fake_messages.requests[0]["headers"]
    assert headers["x-api-key"] == KEY
    assert "authorization" not in headers
    assert not any("should-not-leave" in value for value in headers.values())


def test_missing_key_fails_without_a_request(fake_messages):
    keychain.delete(keychain.ANTHROPIC)
    result = run()
    assert result["status"] == "failed"
    assert result["error"] == NO_KEY
    assert "usage_unknown" not in result
    assert fake_messages.requests == []


def test_environment_key_is_not_a_substitute_for_the_keychain(fake_messages, monkeypatch):
    keychain.delete(keychain.ANTHROPIC)
    monkeypatch.setenv("ANTHROPIC_API_KEY", "sk-ant-env-should-not-leave-0123456789")
    result = run()
    assert result["error"] == NO_KEY
    assert fake_messages.requests == []


def test_a_keychain_key_wins_over_the_sign_in(fake_messages, sign_in):
    fake_messages.reply(message_stream())
    result = run()
    assert result["status"] == "succeeded", result
    headers = fake_messages.requests[0]["headers"]
    assert headers["x-api-key"] == KEY
    assert "authorization" not in headers


def test_the_sign_in_is_used_when_there_is_no_key(fake_messages, sign_in):
    keychain.delete(keychain.ANTHROPIC)
    fake_messages.reply(message_stream())
    result = run()
    assert result["status"] == "succeeded", result
    headers = fake_messages.requests[0]["headers"]
    assert headers["authorization"] == f"Bearer {sign_in}"
    assert "x-api-key" not in headers
    assert sign_in not in json.dumps(result)


@pytest.mark.parametrize("name", ["ANTHROPIC_API_KEY", "ANTHROPIC_AUTH_TOKEN"])
def test_environment_credentials_are_not_read_with_the_sign_in(
    fake_messages, sign_in, monkeypatch, name
):
    keychain.delete(keychain.ANTHROPIC)
    monkeypatch.setenv(name, "env-credential-should-not-leave-0123456789")
    fake_messages.reply(message_stream())
    result = run()
    assert result["status"] == "succeeded", result
    headers = fake_messages.requests[0]["headers"]
    assert headers["authorization"] == f"Bearer {sign_in}"
    assert "x-api-key" not in headers
    assert not any("should-not-leave" in value for value in headers.values())


def test_keychain_failure_fails_without_a_request(fake_messages, monkeypatch):
    monkeypatch.setenv("FAKE_SECURITY_FAIL", "1")
    result = run()
    assert result["status"] == "failed" and "macOS Keychain access failed" in result["error"]
    assert fake_messages.requests == []


def test_a_request_that_gets_no_reply_is_billed_unknown(fake_messages):
    fake_messages.reply(HANG)
    result = run(timeout=2)
    assert result["status"] == "failed" and result["usage_unknown"] is True
    assert result["usage"] is None and len(fake_messages.requests) == 1


def test_a_connection_refused_before_the_request_is_not_billed(fake_messages, monkeypatch):
    closed = socket.socket()
    closed.bind(("127.0.0.1", 0))
    port = closed.getsockname()[1]
    closed.close()
    monkeypatch.setattr(agent_claude, "_BASE_URL", f"http://127.0.0.1:{port}")
    result = run(timeout=2)
    assert result["status"] == "failed" and "usage_unknown" not in result


def test_a_dropped_sent_request_is_not_retried_and_is_billed_unknown(fake_messages):
    fake_messages.reply(DROP)
    fake_messages.reply(message_stream())
    result = run()
    assert result["status"] == "failed" and result["usage_unknown"] is True
    assert len(fake_messages.requests) == 1


def test_refusal_fails_with_category_and_writes_nothing(fake_messages):
    fake_messages.reply(
        message_stream(
            text="",
            stop_reason="refusal",
            stop_details={"type": "refusal", "category": "cyber", "explanation": None},
        )
    )
    result = run()
    assert result["status"] == "failed" and result["error"] == "Claude refused the request (cyber)"
    assert result["usage"]["input_tokens"] == 3 and "usage_unknown" not in result


def test_refusal_without_category_is_recorded_as_none(fake_messages):
    fake_messages.reply(message_stream(text="", stop_reason="refusal"))
    assert run()["error"] == "Claude refused the request (no category given)"


@pytest.mark.parametrize(
    "stop_reason, error",
    [
        ("max_tokens", f"The output limit of {MAX_TOKENS} tokens was reached"),
        ("stop_sequence", "response stopped without end_turn: stop_sequence"),
    ],
)
def test_stop_reasons_other_than_end_turn_fail(fake_messages, stop_reason, error):
    fake_messages.reply(message_stream(stop_reason=stop_reason))
    result = run()
    assert result["status"] == "failed" and result["error"] == error
    assert result["usage"]["output_tokens"] == 4
    assert result.get("out_of_tokens", False) is (stop_reason == "max_tokens")


def test_wrong_model_is_billed_but_flagged_unpriceable(fake_messages):
    fake_messages.reply(message_stream(model="claude-sonnet-5-5"))
    result = run()
    assert result["status"] == "failed" and "claude-sonnet-5-5" in result["error"]
    assert result["usage_unknown"] is True and result["usage"]["input_tokens"] == 3


@pytest.mark.parametrize(
    "usage",
    [
        {"cache_read_input_tokens": 5},
        {"cache_creation_input_tokens": 1},
        {"input_tokens": -1},
        {"output_tokens": None},
    ],
)
def test_malformed_or_cached_usage_fails_closed(fake_messages, usage):
    fake_messages.reply(message_stream(usage=usage))
    result = run()
    assert result["status"] == "failed" and result["usage_unknown"] is True


def test_stream_ending_before_message_delta_is_flagged_usage_unknown(fake_messages):
    body = message_stream()
    fake_messages.reply(body[: body.index(b"event: message_delta")])
    result = run()
    assert result["status"] == "failed" and result["usage_unknown"] is True


def test_stream_ending_before_message_start_fails_billed_unknown_without_a_message(
    fake_messages,
):
    fake_messages.reply(b"")
    result = run()
    assert result["status"] == "failed" and result["error"] == "stream ended before message_start"
    assert result["usage_unknown"] is True and result["usage"] is None
    assert "cancelled" not in result


def test_answer_over_output_limit_fails(fake_messages):
    fake_messages.reply(message_stream(text="x" * (OUTPUT_LIMIT + 1)))
    result = run()
    assert result["status"] == "failed" and result["error"] == "agent response exceeds size limit"


def test_rate_limit_and_overload_are_retried_then_succeed(fake_messages):
    fake_messages.reply(error_body("rate_limit_error", "slow down"), 429, {"retry-after": "0.01"})
    fake_messages.reply(error_body("overloaded_error", "busy"), 529, {"retry-after": "0.01"})
    fake_messages.reply(message_stream())
    result = run()
    assert result["status"] == "succeeded", result
    assert len(fake_messages.requests) == 3


def test_billing_error_is_not_retried(fake_messages):
    fake_messages.reply(error_body("invalid_request_error", "Your credit balance is too low"), 400)
    result = run()
    assert result["status"] == "failed" and "credit balance is too low" in result["error"]
    assert len(fake_messages.requests) == 1
    assert "usage_unknown" not in result  # a 400 at the request start is not billed


def test_error_text_is_redacted_and_cut_to_500_characters(fake_messages):
    jwt = "eyJhbGciOi.eyJzdWIiOi.c2lnbmF0dXJl"
    message = f"echo {KEY} Bearer abc.def {jwt} sk-provider-secret-123 " + "x" * 600
    fake_messages.reply(error_body("authentication_error", message), 401)
    result = run()
    assert result["status"] == "failed" and len(result["error"]) <= 500
    for secret in (KEY, "abc.def", jwt, "sk-provider-secret-123"):
        assert secret not in result["error"]
    assert "[redacted]" in result["error"]
    assert result["credential_rejected"] is True


def test_cancel_mid_stream_closes_the_open_stream(fake_messages):
    body = message_stream()
    fake_messages.reply(body, split=body.index(b"event: content_block_start"))
    agent = ClaudeAgent(MODEL)
    outcome = {}
    worker = threading.Thread(target=lambda: outcome.update(run(agent=agent, timeout=20)))
    worker.start()
    assert fake_messages.partial_sent.wait(10)
    agent.cancel_all()
    worker.join(15)
    assert not worker.is_alive()
    assert outcome["status"] == "failed" and outcome.get("cancelled") is True, outcome
    # The request was sent, so the call is billed unknown. Usage is kept only if the client read message_start before the cut.
    assert outcome["usage_unknown"] is True
    assert outcome["usage"] is None or outcome["usage"]["input_tokens"] == 3


def test_cancel_before_send_makes_no_request(fake_messages):
    agent = ClaudeAgent(MODEL)
    agent.cancel_all()
    result = run(agent=agent)
    assert result["status"] == "failed" and result["cancelled"] is True
    assert fake_messages.requests == []


def wait_until(condition, timeout=10):
    deadline = time.monotonic() + timeout
    while not condition():
        assert time.monotonic() < deadline, "condition not reached"
        time.sleep(0.01)


def test_huge_retry_after_fails_promptly_with_a_timeout(fake_messages):
    fake_messages.reply(error_body("overloaded_error", "busy"), 529, {"retry-after": "3600"})
    started = time.monotonic()
    result = run(timeout=30)
    assert result["status"] == "failed" and "retry exceeds the remaining time" in result["error"], (
        result
    )
    assert time.monotonic() - started < 5
    assert len(fake_messages.requests) == 1


def test_cancel_during_retry_pause_returns_cancelled(fake_messages):
    fake_messages.reply(error_body("rate_limit_error", "slow down"), 429, {"retry-after": "30"})
    agent = ClaudeAgent(MODEL)
    outcome = {}
    worker = threading.Thread(target=lambda: outcome.update(run(agent=agent, timeout=60)))
    worker.start()
    wait_until(lambda: len(fake_messages.requests) == 1)
    started = time.monotonic()
    agent.cancel_all()
    worker.join(10)
    assert not worker.is_alive() and time.monotonic() - started < 5
    assert outcome["status"] == "failed" and outcome.get("cancelled") is True, outcome
    assert len(fake_messages.requests) == 1


def test_billing_error_during_retry_loop_is_not_retried_and_keeps_its_message(fake_messages):
    fake_messages.reply(error_body("invalid_request_error", "credit balance too low"), 402)
    result = run()
    assert result["status"] == "failed" and "credit balance too low" in result["error"]
    assert len(fake_messages.requests) == 1


def test_failure_after_message_start_is_billed_unknown_with_partial_usage(fake_messages):
    body = message_stream()
    cut = body.index(b"event: content_block_start")
    fake_messages.reply(body[:cut] + b"event: content_block_start\ndata: {not json\n\n")
    result = run()
    assert result["status"] == "failed", result
    assert result["usage_unknown"] is True and result["usage"]["input_tokens"] == 3
    assert len(fake_messages.requests) == 1


def test_failure_after_the_request_was_sent_is_billed_unknown_even_before_message_start(
    fake_messages,
):
    fake_messages.reply(b"event: content_block_start\ndata: {not json\n\n")
    result = run()
    assert (
        result["status"] == "failed" and result["usage_unknown"] is True and result["usage"] is None
    )


def test_a_later_attempt_that_is_sent_and_fails_is_billed_unknown(fake_messages):
    fake_messages.reply(error_body("overloaded_error", "busy"), 529, {"retry-after": "0.01"})
    fake_messages.reply(b"event: content_block_start\ndata: {not json\n\n")
    result = run()
    assert result["status"] == "failed" and result["usage_unknown"] is True
    assert len(fake_messages.requests) == 2


def test_status_is_ready_when_a_key_is_stored():
    assert agent_claude.claude_status() == {
        "ready": True,
        "detail": "Claude API key is set",
        "models": [{"id": model, "label": label} for model, label in MODELS.items()],
    }


def test_status_is_not_ready_without_a_key():
    keychain.delete(keychain.ANTHROPIC)
    status = agent_claude.claude_status()
    assert status["ready"] is False
    assert status["detail"] == NO_KEY


def test_status_is_ready_through_the_sign_in_without_a_key(monkeypatch, sign_in):
    keychain.delete(keychain.ANTHROPIC)

    def broken(*args, **kwargs):
        raise AssertionError("the status check must not build a client")

    monkeypatch.setattr(agent_claude.anthropic, "Anthropic", broken)
    status = agent_claude.claude_status()
    assert status["ready"] is True and status["detail"] == "Signed in with ant"
    assert SIGN_IN_TOKEN not in json.dumps(status)


def test_status_is_not_ready_when_the_selected_sign_in_is_missing(sign_in, monkeypatch):
    keychain.delete(keychain.ANTHROPIC)
    monkeypatch.setenv("ANTHROPIC_PROFILE", "work")
    status = agent_claude.claude_status()
    assert status["ready"] is False and status["detail"] == NO_KEY


def test_an_oauth_token_is_redacted_from_errors():
    text = agent_claude._redact(f"refused {SIGN_IN_TOKEN}", None)
    assert "oat01" not in text and "signed-in" not in text


def test_status_reports_a_keychain_error_and_never_raises(monkeypatch):
    monkeypatch.setenv("FAKE_SECURITY_FAIL", "1")
    status = agent_claude.claude_status()
    assert status["ready"] is False
    assert status["detail"].startswith("macOS Keychain access failed")
    assert KEY not in json.dumps(status)


def test_status_makes_no_network_call(monkeypatch):
    def broken(*args, **kwargs):
        raise AssertionError("the status check must not build a client")

    monkeypatch.setattr(agent_claude.anthropic, "Anthropic", broken)
    assert agent_claude.claude_status()["ready"] is True


def test_claude_status_has_the_fixture_shape():
    fixture = json.loads((Path(__file__).parent / "fixtures/duke-bridge-v3.json").read_text())
    assert agent_claude.claude_status() == fixture["examples"]["systemStatusWithApiKey"]["claude"]


@pytest.mark.parametrize("streamed", [True, False])
def test_a_real_call_from_a_step_is_journaled_and_counted_by_settled_spend(
    fake_messages, tmp_path, streamed
):
    from datetime import UTC, datetime

    from hypertrial.audit import engine
    from hypertrial.audit.agents import ClaudeBackend
    from hypertrial.audit.records import Audit, AuditStatus, Budget, Inventory, Scope
    from hypertrial.audit.store import Store
    from hypertrial.cost import CostCap

    fake_messages.reply(message_stream() if streamed else no_delta_stream())
    audit = Audit(
        id="aud-1",
        repo=str(tmp_path),
        revision="1" * 40,
        scope=Scope(),
        model=MODEL,
        budget=Budget(dollars=5, wall_clock_seconds=3600, scl_rounds=3, ivl_rounds=5),
        status=AuditStatus.DRAFTING_CAS,
        created=datetime.now(UTC),
    )
    store = Store.create(tmp_path / "state", audit)

    def backend(current, spent):
        stopped = threading.Event()
        cap = CostCap(
            ClaudeAgent(MODEL), current.budget.dollars, stopped.set, stopped.is_set, spent=spent
        )
        return ClaudeBackend(MODEL, cap)

    def draft(ctx):
        ctx.ask("generator", "cas.draft", artifact={}, schema=SCHEMA)
        return AuditStatus.AWAITING_CAS_APPROVAL

    def start(ctx):
        ctx.meter.inventory = ctx.put(Inventory(revision=audit.revision, items=[]))
        return AuditStatus.DRAFTING_CAS

    steps = {engine.START: start, AuditStatus.DRAFTING_CAS: draft}
    approvals = engine.JournalApprovals(tmp_path / "state", "aud-1")
    result = engine.Engine(
        store, clock=time.monotonic, cancelled=lambda: None, approvals=approvals, steps=steps
    ).run(backend)
    assert result.status is AuditStatus.AWAITING_CAS_APPROVAL, result.hold_reason

    [call] = [event for event in store.events() if event.kind == "agent.call"]
    cost = json.loads(call.note)["cost"]
    assert cost > 0 and call.record
    assert engine.settled_spend(store, engine.read_meter(store)) == pytest.approx(cost)
    note = json.loads(call.note)
    assert (note["input_tokens"], note["output_tokens"]) == (3, 4)  # BASE_USAGE
    assert note["effort"] == "medium"
    if streamed:
        assert isinstance(note["first_delta_seconds"], float)
    else:
        assert "first_delta_seconds" not in note
