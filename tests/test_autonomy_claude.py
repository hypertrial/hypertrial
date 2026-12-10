import json
import os
import stat
import subprocess
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

import pytest

from mentat import autonomy_claude
from mentat.autonomy_claude import MODEL, ClaudeAgent
from mentat.autonomy_runtime import AGENT_SCHEMA, OUTPUT_LIMIT

ANT_TOKEN = "oauth-access-token-for-tests"
RESULT = {"schema_version": 1, "decision": "accept", "summary": "ok", "requirements": [], "claims": [],
          "findings": [], "verification_requests": [], "defects": [], "changes": []}
RESULT_TEXT = json.dumps(RESULT)
BASE_USAGE = {"input_tokens": 3, "output_tokens": 4, "cache_creation_input_tokens": 0, "cache_read_input_tokens": 0}


UNSUPPORTED_SCHEMA_KEYS = {"minLength", "maxLength", "minItems", "maxItems", "minimum", "maximum", "multipleOf"}


def schema_keys(node):
    if isinstance(node, dict):
        for key, value in node.items():
            yield key
            yield from schema_keys(value)
    elif isinstance(node, list):
        for value in node:
            yield from schema_keys(value)


def sse(*events):
    return "".join(f"event: {name}\ndata: {json.dumps(data)}\n\n" for name, data in events).encode("utf-8")


def message_stream(text=RESULT_TEXT, stop_reason="end_turn", model=MODEL, usage=None, stop_details=None):
    usage = {**BASE_USAGE, **(usage or {})}
    return sse(
        ("message_start", {"type": "message_start", "message": {
            "id": "msg_1", "type": "message", "role": "assistant", "model": model, "content": [],
            "stop_reason": None, "stop_sequence": None, "usage": usage}}),
        ("content_block_start", {"type": "content_block_start", "index": 0,
                                 "content_block": {"type": "text", "text": ""}}),
        ("content_block_delta", {"type": "content_block_delta", "index": 0,
                                 "delta": {"type": "text_delta", "text": text}}),
        ("content_block_stop", {"type": "content_block_stop", "index": 0}),
        ("message_delta", {"type": "message_delta", "delta": {
            "stop_reason": stop_reason, "stop_sequence": None, "stop_details": stop_details}, "usage": usage}),
        ("message_stop", {"type": "message_stop"}),
    )


def error_body(kind, message):
    return json.dumps({"type": "error", "error": {"type": kind, "message": message}}).encode("utf-8")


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
                fake.requests.append({"path": self.path, "headers": {k.lower(): v for k, v in self.headers.items()},
                                      "body": json.loads(raw)})
                status, body, headers, split = fake.replies.pop(0) if fake.replies else (
                    500, error_body("api_error", "no scripted reply"), {}, None)
            self.send_response(status)
            self.send_header("Content-Type", "text/event-stream" if status == 200 else "application/json")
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
    for name in ("ANTHROPIC_API_KEY", "ANTHROPIC_AUTH_TOKEN", "ANTHROPIC_BASE_URL", "ANTHROPIC_CUSTOM_HEADERS",
                 "ANTHROPIC_PROFILE"):
        monkeypatch.delenv(name, raising=False)
    monkeypatch.setenv("HOME", str(tmp_path / "home"))
    monkeypatch.setattr(autonomy_claude, "_status_cache", None)


@pytest.fixture
def fake_messages(monkeypatch):
    fake = FakeMessages()
    server = ThreadingHTTPServer(("127.0.0.1", 0), handler_for(fake))
    thread = threading.Thread(target=server.serve_forever, kwargs={"poll_interval": 0.01}, daemon=True)
    thread.start()
    monkeypatch.setattr(autonomy_claude, "_BASE_URL", f"http://127.0.0.1:{server.server_address[1]}")
    yield fake
    fake.release.set()
    server.shutdown()
    server.server_close()


@pytest.fixture
def fake_ant(monkeypatch, tmp_path):
    """A stand-in `ant` on PATH. It fails if a credential variable reached its environment.

    `auth status` prints the file ant_status.txt and exits with the number in ant_status.rc (default 0).
    """
    bin_dir = tmp_path / "bin"
    bin_dir.mkdir()
    ant = bin_dir / "ant"
    status = tmp_path / "ant_status.txt"
    status.write_text("")
    ant.write_text(
        "#!/bin/sh\n"
        'if [ -n "${ANTHROPIC_API_KEY+x}" ] || [ -n "${ANTHROPIC_AUTH_TOKEN+x}" ]; then\n'
        '  echo "credential variable reached ant" >&2\n'
        "  exit 3\n"
        "fi\n"
        'case "$*" in\n'
        f"  'auth print-credentials --access-token') printf '%s\\n' '{ANT_TOKEN}' ;;\n"
        f"  'auth status') cat '{status}'; exit \"$(cat '{status}.rc' 2>/dev/null || echo 0)\" ;;\n"
        "  *) exit 4 ;;\n"
        "esac\n")
    ant.chmod(0o755)
    monkeypatch.setenv("PATH", f"{bin_dir}{os.pathsep}{os.environ['PATH']}")
    return ant


@pytest.fixture
def ant_status(fake_ant, tmp_path):
    """Write what `ant auth status` prints (and its exit code) for the fake ant."""
    def write(text, code=0):
        (tmp_path / "ant_status.txt").write_text(text)
        (tmp_path / "ant_status.txt.rc").write_text(str(code))
    return write


def run(tmp_path, purpose="generator", agent=None, timeout=30):
    job = {"payload": {"prompt": "review the source", "purpose": purpose}}
    return (agent or ClaudeAgent()).run(tmp_path, job, tmp_path / "out", timeout_seconds=timeout)


def test_audits_run_at_high_effort_and_other_efforts_are_refused(fake_messages, fake_ant, tmp_path):
    fake_messages.reply(message_stream())
    result = run(tmp_path, agent=ClaudeAgent("high"))
    assert result["status"] == "succeeded", result
    assert fake_messages.requests[0]["body"]["output_config"]["effort"] == "high"
    assert json.loads((tmp_path / "out" / "claude-events.jsonl").read_text())["effort"] == "high"
    with pytest.raises(ValueError, match="unsupported Claude effort"):
        ClaudeAgent("low")


def artifacts(tmp_path):
    out = tmp_path / "out"
    return sorted(path.name for path in out.iterdir()) if out.exists() else []


def test_success_sends_pinned_request_and_writes_private_artifacts(fake_messages, fake_ant, tmp_path):
    fake_messages.reply(message_stream())
    result = run(tmp_path)
    assert result["status"] == "succeeded", result
    assert result["result"] == RESULT
    assert result["session_id"] == "msg_1" and result["model"] == MODEL and result["backend"] == "claude"
    assert result["events"][0]["stop_reason"] == "end_turn"
    request = fake_messages.requests[0]
    body = request["body"]
    assert request["path"] == "/v1/messages" and body.pop("stream") is True
    assert body == {
        "model": MODEL, "max_tokens": autonomy_claude.MAX_TOKENS, "messages": [{"role": "user", "content": "review the source"}],
        "thinking": {"type": "adaptive"},
        "output_config": {"effort": "xhigh", "format": {"type": "json_schema", "schema": autonomy_claude._API_SCHEMA}},
    }
    schema = autonomy_claude._API_SCHEMA
    assert not UNSUPPORTED_SCHEMA_KEYS & set(schema_keys(schema))
    assert "minLength" in json.dumps(AGENT_SCHEMA)  # the full schema is unchanged; accept_answer still enforces it
    assert request["headers"]["authorization"] == f"Bearer {ANT_TOKEN}"
    assert "anthropic-beta" not in request["headers"]
    out = tmp_path / "out"
    assert artifacts(tmp_path) == ["claude-events.jsonl", "claude-result.json"]
    for name in artifacts(tmp_path):
        assert stat.S_IMODE(os.stat(out / name).st_mode) == 0o600
    event = json.loads((out / "claude-events.jsonl").read_text())
    assert event["type"] == "message.completed" and event["message_id"] == "msg_1"
    assert event["model"] == MODEL and event["effort"] == "xhigh" and event["request_id"] == "req_1"
    assert json.loads((out / "claude-result.json").read_text()) == RESULT


def test_token_is_absent_from_every_output_file(fake_messages, fake_ant, tmp_path):
    fake_messages.reply(message_stream())
    result = run(tmp_path)
    assert ANT_TOKEN not in json.dumps(result)
    for name in artifacts(tmp_path):
        assert ANT_TOKEN not in (tmp_path / "out" / name).read_text()


def test_environment_keys_are_neither_sent_nor_read(fake_messages, fake_ant, tmp_path, monkeypatch):
    # ant would refuse a stripped-environment violation, so success also proves the child env is clean.
    monkeypatch.setenv("ANTHROPIC_API_KEY", "sk-env-should-not-leave")
    monkeypatch.setenv("ANTHROPIC_AUTH_TOKEN", "env-token-should-not-leave")
    monkeypatch.setenv("ANTHROPIC_BASE_URL", "http://127.0.0.1:9")
    fake_messages.reply(message_stream())
    result = run(tmp_path)
    assert result["status"] == "succeeded", result
    headers = fake_messages.requests[0]["headers"]
    assert "x-api-key" not in headers
    assert headers["authorization"] == f"Bearer {ANT_TOKEN}"
    assert not any("should-not-leave" in value for value in headers.values())


def test_refusal_fails_with_category_and_writes_nothing(fake_messages, fake_ant, tmp_path):
    fake_messages.reply(message_stream(text="", stop_reason="refusal",
                                       stop_details={"type": "refusal", "category": "cyber", "explanation": None}))
    result = run(tmp_path)
    assert result["status"] == "failed" and result["error"] == "refusal: cyber"
    assert result["usage"]["input_tokens"] == 3 and "usage_unknown" not in result
    assert artifacts(tmp_path) == []


def test_refusal_without_category_is_recorded_as_none(fake_messages, fake_ant, tmp_path):
    fake_messages.reply(message_stream(text="", stop_reason="refusal"))
    assert run(tmp_path)["error"] == "refusal: none"


@pytest.mark.parametrize("stop_reason, error", [
    ("max_tokens", "output limit reached"),
    ("stop_sequence", "response stopped without end_turn: stop_sequence"),
])
def test_stop_reasons_other_than_end_turn_fail(fake_messages, fake_ant, tmp_path, stop_reason, error):
    fake_messages.reply(message_stream(stop_reason=stop_reason))
    result = run(tmp_path)
    assert result["status"] == "failed" and result["error"] == error
    assert result["usage"]["output_tokens"] == 4 and artifacts(tmp_path) == []


def test_wrong_model_is_billed_but_flagged_unpriceable(fake_messages, fake_ant, tmp_path):
    fake_messages.reply(message_stream(model="claude-sonnet-5"))
    result = run(tmp_path)
    assert result["status"] == "failed" and "claude-sonnet-5" in result["error"]
    assert result["usage_unknown"] is True and result["usage"]["input_tokens"] == 3
    assert artifacts(tmp_path) == []


@pytest.mark.parametrize("usage", [
    {"cache_read_input_tokens": 5},
    {"cache_creation_input_tokens": 1},
    {"input_tokens": -1},
    {"output_tokens": None},
])
def test_malformed_or_cached_usage_fails_closed(fake_messages, fake_ant, tmp_path, usage):
    fake_messages.reply(message_stream(usage=usage))
    result = run(tmp_path)
    assert result["status"] == "failed" and result["usage_unknown"] is True
    assert artifacts(tmp_path) == []


def test_stream_ending_before_message_delta_is_flagged_usage_unknown(fake_messages, fake_ant, tmp_path):
    body = message_stream()
    fake_messages.reply(body[:body.index(b"event: message_delta")])
    result = run(tmp_path)
    assert result["status"] == "failed" and result["usage_unknown"] is True
    assert artifacts(tmp_path) == []


def test_stream_ending_before_message_start_fails_billed_unknown_without_a_message(fake_messages, fake_ant, tmp_path):
    fake_messages.reply(b"")
    result = run(tmp_path)
    assert result["status"] == "failed" and result["error"] == "stream ended before message_start"
    assert result["usage_unknown"] is True and result["usage"] is None
    assert "cancelled" not in result and artifacts(tmp_path) == []


def test_answer_over_output_limit_fails(fake_messages, fake_ant, tmp_path):
    fake_messages.reply(message_stream(text="x" * (OUTPUT_LIMIT + 1)))
    result = run(tmp_path)
    assert result["status"] == "failed" and result["error"] == "agent response exceeds size limit"


def test_rate_limit_and_overload_are_retried_then_succeed(fake_messages, fake_ant, tmp_path):
    fake_messages.reply(error_body("rate_limit_error", "slow down"), 429, {"retry-after": "0.01"})
    fake_messages.reply(error_body("overloaded_error", "busy"), 529, {"retry-after": "0.01"})
    fake_messages.reply(message_stream())
    result = run(tmp_path)
    assert result["status"] == "succeeded", result
    assert len(fake_messages.requests) == 3


def test_billing_error_is_not_retried(fake_messages, fake_ant, tmp_path):
    fake_messages.reply(error_body("invalid_request_error", "Your credit balance is too low"), 400)
    result = run(tmp_path)
    assert result["status"] == "failed" and "credit balance is too low" in result["error"]
    assert len(fake_messages.requests) == 1
    assert "usage_unknown" not in result  # a 400 at the request start is not billed


def test_error_text_is_redacted_and_cut_to_500_characters(fake_messages, fake_ant, tmp_path):
    jwt = "eyJhbGciOi.eyJzdWIiOi.c2lnbmF0dXJl"
    message = f"echo {ANT_TOKEN} Bearer abc.def {jwt} sk-provider-secret-123 " + "x" * 600
    fake_messages.reply(error_body("authentication_error", message), 401)
    result = run(tmp_path)
    assert result["status"] == "failed" and len(result["error"]) <= 500
    for secret in (ANT_TOKEN, "abc.def", jwt, "sk-provider-secret-123"):
        assert secret not in result["error"]
    assert "[redacted]" in result["error"]


def test_cancel_mid_stream_closes_the_open_stream(fake_messages, fake_ant, tmp_path):
    body = message_stream()
    fake_messages.reply(body, split=body.index(b"event: content_block_start"))
    agent = ClaudeAgent()
    outcome = {}
    worker = threading.Thread(target=lambda: outcome.update(run(tmp_path, agent=agent, timeout=20)))
    worker.start()
    assert fake_messages.partial_sent.wait(10)
    agent.cancel_all()
    worker.join(15)
    assert not worker.is_alive()
    assert outcome["status"] == "failed" and outcome.get("cancelled") is True, outcome
    # The request was sent, so the call is billed unknown. Usage is kept only if the client read message_start before the cut.
    assert outcome["usage_unknown"] is True
    assert outcome["usage"] is None or outcome["usage"]["input_tokens"] == 3
    assert artifacts(tmp_path) == []


def test_cancel_before_send_makes_no_request(fake_messages, fake_ant, tmp_path):
    agent = ClaudeAgent()
    agent.cancel_all()
    result = run(tmp_path, agent=agent)
    assert result["status"] == "failed" and result["cancelled"] is True
    assert fake_messages.requests == []


def test_missing_ant_fails_without_a_request(fake_messages, tmp_path, monkeypatch):
    empty = tmp_path / "empty-bin"
    empty.mkdir()
    monkeypatch.setenv("PATH", str(empty))
    result = run(tmp_path)
    assert result["status"] == "failed" and "ant CLI was not found" in result["error"]
    assert fake_messages.requests == []


def test_ant_sign_in_failure_fails_without_a_request(fake_messages, fake_ant, tmp_path):
    fake_ant.write_text("#!/bin/sh\necho 'not signed in' >&2\nexit 1\n")
    result = run(tmp_path)
    assert result["status"] == "failed" and "print-credentials failed (1)" in result["error"]
    assert fake_messages.requests == []


def wait_until(condition, timeout=10):
    deadline = time.monotonic() + timeout
    while not condition():
        assert time.monotonic() < deadline, "condition not reached"
        time.sleep(0.01)


@pytest.mark.parametrize("change", [
    {"summary": ""},
    {"summary": "   "},
    {"verification_requests": [{"argv": [], "claim_ids": [], "method": "run"}]},
    {"verification_requests": [{"argv": [""], "claim_ids": [], "method": "run"}]},
])
def test_answers_violating_the_full_schema_are_rejected(fake_messages, fake_ant, tmp_path, change):
    # The API gets the stripped schema; accept_answer still enforces minLength and minItems on the answer.
    fake_messages.reply(message_stream(text=json.dumps({**RESULT, **change})))
    result = run(tmp_path)
    assert result["status"] == "failed" and "invalid agent" in result["error"], result
    assert artifacts(tmp_path) == []


def test_huge_retry_after_fails_promptly_with_a_timeout(fake_messages, fake_ant, tmp_path):
    fake_messages.reply(error_body("overloaded_error", "busy"), 529, {"retry-after": "3600"})
    started = time.monotonic()
    result = run(tmp_path, timeout=30)
    assert result["status"] == "failed" and "retry exceeds the remaining time" in result["error"], result
    assert time.monotonic() - started < 5
    assert len(fake_messages.requests) == 1


def test_cancel_during_retry_pause_returns_cancelled(fake_messages, fake_ant, tmp_path):
    fake_messages.reply(error_body("rate_limit_error", "slow down"), 429, {"retry-after": "30"})
    agent = ClaudeAgent()
    outcome = {}
    worker = threading.Thread(target=lambda: outcome.update(run(tmp_path, agent=agent, timeout=60)))
    worker.start()
    wait_until(lambda: len(fake_messages.requests) == 1)
    started = time.monotonic()
    agent.cancel_all()
    worker.join(10)
    assert not worker.is_alive() and time.monotonic() - started < 5
    assert outcome["status"] == "failed" and outcome.get("cancelled") is True, outcome
    assert len(fake_messages.requests) == 1 and artifacts(tmp_path) == []


def test_billing_error_during_retry_loop_is_not_retried_and_keeps_its_message(fake_messages, fake_ant, tmp_path):
    fake_messages.reply(error_body("invalid_request_error", "credit balance too low"), 402)
    result = run(tmp_path)
    assert result["status"] == "failed" and "credit balance too low" in result["error"]
    assert len(fake_messages.requests) == 1


def test_failure_after_message_start_is_billed_unknown_with_partial_usage(fake_messages, fake_ant, tmp_path):
    body = message_stream()
    cut = body.index(b"event: content_block_start")
    fake_messages.reply(body[:cut] + b"event: content_block_start\ndata: {not json\n\n")
    result = run(tmp_path)
    assert result["status"] == "failed", result
    assert result["usage_unknown"] is True and result["usage"]["input_tokens"] == 3
    assert len(fake_messages.requests) == 1 and artifacts(tmp_path) == []


def test_failure_after_the_request_was_sent_is_billed_unknown_even_before_message_start(fake_messages, fake_ant, tmp_path):
    fake_messages.reply(b"event: content_block_start\ndata: {not json\n\n")
    result = run(tmp_path)
    assert result["status"] == "failed" and result["usage_unknown"] is True and result["usage"] is None


def test_a_later_attempt_that_is_sent_and_fails_is_billed_unknown(fake_messages, fake_ant, tmp_path):
    fake_messages.reply(error_body("overloaded_error", "busy"), 529, {"retry-after": "0.01"})
    fake_messages.reply(b"event: content_block_start\ndata: {not json\n\n")
    result = run(tmp_path)
    assert result["status"] == "failed" and result["usage_unknown"] is True
    assert len(fake_messages.requests) == 2 and artifacts(tmp_path) == []


def test_the_ant_call_waits_no_longer_than_the_remaining_deadline(fake_messages, fake_ant, tmp_path, monkeypatch):
    waits = []
    real_run = subprocess.run

    def spy(argv, **kwargs):
        if "print-credentials" in argv:
            waits.append(kwargs["timeout"])
        return real_run(argv, **kwargs)

    monkeypatch.setattr(autonomy_claude.subprocess, "run", spy)
    fake_messages.reply(message_stream())
    assert run(tmp_path, timeout=5)["status"] == "succeeded"
    assert waits and all(0 < wait <= 5 for wait in waits)


def test_signed_in_when_credentials_block_has_an_active_row(fake_ant, ant_status):
    ant_status("Credentials\n  (active) * Profile (user_oauth)\n  expires 2026-12-10T00:00:00Z\n\n"
               "Configuration\n  (active) * workspace default\n")
    assert autonomy_claude.claude_status() == {"installed": True, "signedIn": True, "model": MODEL,
                                               "detail": "Signed in to Claude"}


def test_exit_code_of_ant_auth_status_is_ignored(fake_ant, ant_status):
    ant_status("Credentials\n  (active) * Profile (user_oauth)\n", code=2)
    assert autonomy_claude.claude_status()["signedIn"] is True


def test_not_signed_in_when_only_other_blocks_have_active_rows(fake_ant, ant_status):
    ant_status('Credentials\n  (profile "default" not configured, run ant auth login)\n\n'
               "Configuration\n  (active) * workspace default\n")
    status = autonomy_claude.claude_status()
    assert status["installed"] is True and status["signedIn"] is False
    assert status["detail"] == "Not signed in: run Sign In to Claude"


def test_missing_ant_reports_not_installed(tmp_path, monkeypatch):
    empty = tmp_path / "empty-bin"
    empty.mkdir()
    monkeypatch.setenv("PATH", str(empty))
    assert autonomy_claude.claude_status() == {"installed": False, "signedIn": False, "model": MODEL,
                                               "detail": "ant is not installed"}


def test_claude_status_never_raises(fake_ant, monkeypatch):
    def broken(*args, **kwargs):
        raise OSError("boom")
    monkeypatch.setattr(autonomy_claude.subprocess, "run", broken)
    status = autonomy_claude.claude_status()
    assert status["installed"] is True and status["signedIn"] is False
    assert status["detail"] == "Could not check the Claude sign-in: ant auth status failed"


def test_status_child_environment_has_no_api_keys(fake_ant, ant_status, monkeypatch):
    # The fake ant exits 3 and prints nothing when a credential variable reaches it.
    monkeypatch.setenv("ANTHROPIC_API_KEY", "sk-should-not-reach-ant")
    ant_status("Credentials\n  (active) * Profile (user_oauth)\n")
    assert autonomy_claude.claude_status()["signedIn"] is True


def test_custom_headers_in_the_environment_replace_the_authorization_header_as_documented(fake_messages, fake_ant, tmp_path,
                                                                                         monkeypatch):
    # Documented in _send: the SDK merges ANTHROPIC_CUSTOM_HEADERS over the bearer token. The token is still sent only
    # in this one header to the configured host.
    monkeypatch.setenv("ANTHROPIC_CUSTOM_HEADERS", "Authorization: x")
    fake_messages.reply(message_stream())
    run(tmp_path)
    headers = fake_messages.requests[0]["headers"]
    assert headers["authorization"] == "x"
    assert not any(ANT_TOKEN in value for value in headers.values())


def test_status_is_cached_for_a_minute_until_forgotten(fake_ant, ant_status):
    ant_status("Credentials\n  (profile \"default\" not configured, run ant auth login)\n")
    assert autonomy_claude.claude_status()["signedIn"] is False
    ant_status("Credentials\n  (active) * Profile (user_oauth)\n")
    assert autonomy_claude.claude_status()["signedIn"] is False  # served from the cache
    autonomy_claude.forget_claude_status()
    assert autonomy_claude.claude_status()["signedIn"] is True


def test_status_is_checked_again_after_a_minute(fake_ant, ant_status, monkeypatch):
    stale = {"installed": True, "signedIn": False, "model": MODEL, "detail": "old"}
    monkeypatch.setattr(autonomy_claude, "_status_cache", (time.monotonic() - 61, stale))
    ant_status("Credentials\n  (active) * Profile (user_oauth)\n")
    assert autonomy_claude.claude_status()["signedIn"] is True
