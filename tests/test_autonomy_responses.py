import hashlib
import http.client
import json
import os
import socket
import stat

import pytest

from mentat import autonomy_responses, autonomy_runtime
from mentat.autonomy_runtime import _MODEL, AGENT_SCHEMA, OUTPUT_LIMIT

KEY = "sk-test-1234567890abcdef"
FILE_KEY = "sk-file-0987654321"
RESULT = {"schema_version": 1, "decision": "accept", "summary": "ok", "requirements": [], "claims": [],
          "findings": [], "verification_requests": [], "defects": [], "changes": []}
JOB = {"payload": {"prompt": "review the source", "purpose": "generator"}}


class FakeResponse:
    def __init__(self, status, payload, headers=None):
        self.status = status
        self._body = payload if isinstance(payload, bytes) else json.dumps(payload).encode("utf-8")
        self._headers = {key.lower(): value for key, value in (headers or {}).items()}

    def read(self, amount=-1):
        body, self._body = self._body, b""
        return body

    def getheader(self, name, default=None):
        return self._headers.get(name.lower(), default)


class FakeSocket:
    def __init__(self):
        self.calls = []

    def shutdown(self, how):
        self.calls.append(("shutdown", how))

    def close(self):
        self.calls.append("close")

    def settimeout(self, value):
        self.calls.append(("settimeout", value))


def completed(model=_MODEL, text=None):
    message = {"type": "message", "content": [{"type": "output_text", "text": text or json.dumps(RESULT)}]}
    return {"id": "resp_1", "status": "completed", "model": model,
            "usage": {"input_tokens": 3, "output_tokens": 4, "total_tokens": 7},
            "output": [{"type": "reasoning", "summary": []}, message]}


def with_output(parts):
    response = completed()
    response["output"][1]["content"] = parts
    return response


def write_key_file(path, text=f"OPENAI_API_KEY={FILE_KEY}\n", mode=0o600):
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(text)
    os.chmod(path, mode)
    return path


@pytest.fixture
def fake_http(monkeypatch, tmp_path):
    monkeypatch.setenv("OPENAI_API_KEY", KEY)
    monkeypatch.setenv("MENTAT_OPENAI_ENV_FILE", str(tmp_path / "missing.env"))
    state = {"script": [], "requests": [], "sockets": [], "on_request": None, "on_response": None}

    class Connection:
        def __init__(self, timeout):
            self.sock = None

        def connect(self):
            if state["on_request"]:
                state["on_request"]()  # runs before this connection has a socket, like a cancel during connect
            self.sock = FakeSocket()
            state["sockets"].append(self.sock)

        def request(self, method, path, body=None, headers=None):
            state["requests"].append({"method": method, "path": path, "body": json.loads(body), "headers": headers})

        def getresponse(self):
            if state["on_response"]:
                state["on_response"]()
            item = state["script"].pop(0)
            if isinstance(item, BaseException):
                raise item
            return item

        def close(self):
            pass

    monkeypatch.setattr(autonomy_responses, "_connection", lambda timeout: Connection(timeout))
    return state


@pytest.fixture
def pauses(monkeypatch):
    delays = []
    monkeypatch.setattr(autonomy_responses.ResponsesAgent, "_pause", lambda self, delay, deadline: delays.append(delay))
    return delays


def run_job(tmp_path, purpose="generator", agent=None):
    job = {"payload": {"prompt": "review the source", "purpose": purpose}}
    return (agent or autonomy_responses.ResponsesAgent()).run(tmp_path, job, tmp_path / "out", timeout_seconds=30)


def test_success_sends_strict_request_and_writes_private_artifacts(fake_http, tmp_path):
    fake_http["script"].append(FakeResponse(200, completed(), {"x-request-id": "req_1"}))
    result = run_job(tmp_path)
    assert result["status"] == "succeeded", result
    assert result["result"] == RESULT
    assert result["session_id"] == "resp_1" and result["model"] == _MODEL and result["backend"] == "responses"
    assert result["events"] == [{"type": "response.completed", "response_id": "resp_1", "model": _MODEL,
                                 "reasoning_effort": "unverified", "store": "unverified",
                                 "usage": {"input_tokens": 3, "output_tokens": 4, "total_tokens": 7}, "request_id": "req_1"}]
    request = fake_http["requests"][0]
    assert request["method"] == "POST" and request["path"] == "/v1/responses"
    assert request["body"]["model"] == _MODEL and request["body"]["reasoning"] == {"effort": "high"}
    assert request["body"]["store"] is False and "tools" not in request["body"]
    assert request["body"]["text"]["format"]["type"] == "json_schema" and request["body"]["text"]["format"]["strict"] is True
    assert request["headers"]["Authorization"] == f"Bearer {KEY}"
    assert request["headers"]["User-Agent"].startswith("mentat/")
    assert not {"OpenAI-Organization", "OpenAI-Project"} & set(request["headers"])
    for name in ("responses-result.json", "responses-events.jsonl"):
        assert stat.S_IMODE((tmp_path / "out" / name).stat().st_mode) == 0o600
    assert json.loads((tmp_path / "out" / "responses-result.json").read_text()) == RESULT
    assert KEY not in (tmp_path / "out" / "responses-events.jsonl").read_text()


def test_request_body_sends_prompt_and_exact_agent_schema(fake_http, tmp_path):
    fake_http["script"].append(FakeResponse(200, completed()))
    run_job(tmp_path)
    body = fake_http["requests"][0]["body"]
    assert body["input"] == "review the source"
    assert body["text"]["format"]["schema"] == AGENT_SCHEMA and body["text"]["format"]["name"] == "mentat_agent_result"


def test_incomplete_response_fails(fake_http, tmp_path):
    fake_http["script"].append(FakeResponse(200, {"id": "resp_2", "status": "incomplete", "model": _MODEL,
                                                  "incomplete_details": {"reason": "max_output_tokens"}, "output": []}))
    result = run_job(tmp_path)
    assert result["status"] == "failed" and "max_output_tokens" in result["error"]


def test_refusal_fails(fake_http, tmp_path):
    response = completed()
    response["output"][1]["content"] = [{"type": "refusal", "refusal": "no"}]
    fake_http["script"].append(FakeResponse(200, response))
    result = run_job(tmp_path)
    assert result["status"] == "failed" and "refused" in result["error"]


@pytest.mark.parametrize("parts", [[], [{"type": "output_text", "text": "{}"}] * 2])
def test_output_must_contain_exactly_one_text_part(fake_http, tmp_path, parts):
    fake_http["script"].append(FakeResponse(200, with_output(parts)))
    result = run_job(tmp_path)
    assert result["status"] == "failed" and "exactly one output text" in result["error"]


@pytest.mark.parametrize("body", [b"[]", b'"completed"', b"not json"])
def test_non_object_success_body_fails(fake_http, tmp_path, body):
    fake_http["script"].append(FakeResponse(200, body))
    result = run_job(tmp_path)
    assert result["status"] == "failed" and result["session_id"] is None


def test_oversized_response_body_is_rejected(fake_http, tmp_path):
    fake_http["script"].append(FakeResponse(200, b" " * (OUTPUT_LIMIT + 1)))
    result = run_job(tmp_path)
    assert result["status"] == "failed" and "size limit" in result["error"]


def test_response_body_at_size_limit_is_accepted(fake_http, tmp_path):
    response = completed()
    response["padding"] = ""
    response["padding"] = "x" * (OUTPUT_LIMIT - len(json.dumps(response).encode("utf-8")))
    body = json.dumps(response).encode("utf-8")
    assert len(body) == OUTPUT_LIMIT
    fake_http["script"].append(FakeResponse(200, body))
    assert run_job(tmp_path)["status"] == "succeeded"


@pytest.mark.parametrize("model, accepted", [
    ("gpt-6.1-terra-x", False), ("gpt-6.1-terra-mini", False), ("gpt-6.1-terraX", False), ("gpt-6.1-terra2", False),
    ("gpt-6.1-terra-2026-11-01", True), ("gpt-6.1-terra", True), (None, False),
])
def test_response_model_must_be_pinned_or_hyphen_dated(fake_http, tmp_path, model, accepted):
    fake_http["script"].append(FakeResponse(200, completed(model=model)))
    result = run_job(tmp_path)
    if accepted:
        assert result["status"] == "succeeded" and result["model"] == model
    else:
        assert result["status"] == "failed" and "does not match" in result["error"]


@pytest.mark.parametrize("change", [lambda r: r.pop("id"), lambda r: r.update(id=""), lambda r: r.update(id=7)])
def test_response_identity_is_required(fake_http, tmp_path, change):
    response = completed()
    change(response)
    fake_http["script"].append(FakeResponse(200, response))
    result = run_job(tmp_path)
    assert result["status"] == "failed" and "response identity is required" in result["error"]
    assert not list((tmp_path / "out").glob("responses-*"))


def test_failed_call_after_a_billed_response_reports_its_usage(fake_http, tmp_path):
    response = completed()
    response.pop("id")
    fake_http["script"].append(FakeResponse(200, response))
    result = run_job(tmp_path)
    assert result["status"] == "failed" and result["events"] == []
    assert result["usage"] == {"input_tokens": 3, "output_tokens": 4, "total_tokens": 7}


def test_failed_call_without_a_response_reports_no_usage(fake_http, tmp_path):
    fake_http["script"].append(FakeResponse(400, {"error": {"code": "invalid_request_error", "message": "bad input"}}))
    result = run_job(tmp_path)
    assert result["status"] == "failed" and result["usage"] is None


def test_malformed_200_body_is_billed_but_its_usage_is_unknown(fake_http, tmp_path):
    fake_http["script"].append(FakeResponse(200, b"not json at all"))
    result = run_job(tmp_path)
    assert result["status"] == "failed" and result["usage"] is None
    assert result["usage_unknown"] is True


def test_oversize_200_body_is_billed_but_its_usage_is_unknown(fake_http, tmp_path):
    fake_http["script"].append(FakeResponse(200, b"x" * (OUTPUT_LIMIT + 1)))
    result = run_job(tmp_path)
    assert result["status"] == "failed" and "size limit" in result["error"]
    assert result["usage_unknown"] is True


class BrokenBody(FakeResponse):
    def __init__(self, status, error):
        super().__init__(status, b"")
        self._error = error

    def read(self, amount=-1):
        raise self._error


@pytest.mark.parametrize("error", [http.client.IncompleteRead(b"partial"), ConnectionResetError("reset by peer")])
def test_body_read_failure_after_a_200_is_billed_unknown_and_never_retried(fake_http, tmp_path, error):
    fake_http["script"].append(BrokenBody(200, error))
    result = run_job(tmp_path)
    assert result["status"] == "failed" and result["usage_unknown"] is True
    assert len(fake_http["requests"]) == 1


def test_200_without_usage_that_fails_to_parse_is_flagged_usage_unknown(fake_http, tmp_path):
    response = completed(text="not an answer")
    response.pop("usage")
    fake_http["script"].append(FakeResponse(200, response))
    result = run_job(tmp_path)
    assert result["status"] == "failed" and result["usage_unknown"] is True


def test_connect_uses_a_short_timeout_and_reads_get_the_remaining_budget(fake_http, tmp_path, monkeypatch):
    seen = []
    make = autonomy_responses._connection
    monkeypatch.setattr(autonomy_responses, "_connection", lambda timeout: (seen.append(timeout), make(timeout))[1])
    fake_http["script"].append(FakeResponse(200, completed()))
    result = autonomy_responses.ResponsesAgent().run(tmp_path, JOB, tmp_path / "out", timeout_seconds=600)
    assert result["status"] == "succeeded"
    assert seen and seen[0] == 30
    assert ("settimeout", pytest.approx(600, abs=5)) in [call for call in fake_http["sockets"][0].calls]


def test_reset_while_reading_a_non_200_body_still_retries(fake_http, tmp_path, pauses):
    fake_http["script"].extend([BrokenBody(500, ConnectionResetError("reset by peer")), FakeResponse(200, completed())])
    result = run_job(tmp_path)
    assert result["status"] == "succeeded"
    assert len(fake_http["requests"]) == 2 and len(pauses) == 1


def test_unpriceable_model_is_flagged_usage_unknown(fake_http, tmp_path):
    fake_http["script"].append(FakeResponse(200, completed(model="gpt-5.5")))
    result = run_job(tmp_path)
    assert result["status"] == "failed" and "does not match" in result["error"]
    assert result["usage_unknown"] is True


def test_unconfirmed_reasoning_effort_is_flagged_usage_unknown(fake_http, tmp_path):
    response = completed()
    response["reasoning"] = {"effort": "low"}
    fake_http["script"].append(FakeResponse(200, response))
    result = run_job(tmp_path)
    assert result["status"] == "failed" and result["usage_unknown"] is True


def test_oversize_error_body_is_not_billed(fake_http, tmp_path):
    fake_http["script"].append(FakeResponse(400, b"x" * (OUTPUT_LIMIT + 1)))
    result = run_job(tmp_path)
    assert result["status"] == "failed" and "size limit" in result["error"]
    assert "usage_unknown" not in result


@pytest.mark.parametrize("status, payload", [
    (400, {"error": {"code": "invalid_request_error", "message": "bad input"}}),
    (200, {"id": "resp_2", "status": "incomplete", "model": _MODEL, "incomplete_details": {"reason": "max_output_tokens"}, "output": []}),
    (200, with_output([{"type": "output_text", "text": "not json"}])),
    (200, with_output([])),
    (200, completed(model="gpt-5.5")),
    (200, {key: value for key, value in completed().items() if key != "id"}),
])
def test_failed_runs_write_no_responses_artifacts(fake_http, tmp_path, status, payload):
    fake_http["script"].append(FakeResponse(status, payload))
    result = run_job(tmp_path)
    assert result["status"] == "failed"
    assert list((tmp_path / "out").iterdir()) == []


def test_discriminator_response_with_changes_is_rejected(fake_http, tmp_path):
    change = {"path": "src/app.py", "operation": "write", "content": "x = 1\n"}
    fake_http["script"].append(FakeResponse(200, completed(text=json.dumps({**RESULT, "changes": [change]}))))
    result = run_job(tmp_path, purpose="discriminator")
    assert result["status"] == "failed" and "cannot modify files" in result["error"]
    assert not list((tmp_path / "out").glob("responses-*"))


def test_generator_deferral_with_changes_is_recorded_as_plain_deferral(fake_http, tmp_path):
    change = {"path": "src/app.py", "operation": "write", "content": "x = 1\n"}
    deferral = {**RESULT, "decision": "defer", "summary": "needs source", "changes": [change]}
    raw = json.dumps(deferral)
    fake_http["script"].append(FakeResponse(200, completed(text=raw)))
    result = run_job(tmp_path)
    assert result["status"] == "succeeded", result
    assert result["result"] == {**deferral, "changes": []}
    assert result["discarded_changes"] == ["src/app.py"]
    assert result["rejected_result_sha256"] == hashlib.sha256(raw.encode()).hexdigest()
    artifacts = list((tmp_path / "out").glob("rejected-result-*.json"))
    assert [artifact.read_text() for artifact in artifacts] == [raw]


@pytest.mark.parametrize("field", ["code", "type"])
def test_rate_limit_is_retried_then_succeeds(fake_http, tmp_path, field):
    fake_http["script"].extend([
        FakeResponse(429, {"error": {field: "rate_limit_exceeded", "message": "slow down"}}, {"Retry-After": "0"}),
        FakeResponse(200, completed()),
    ])
    result = run_job(tmp_path)
    assert result["status"] == "succeeded", result
    assert len(fake_http["requests"]) == 2


@pytest.mark.parametrize("code", ["insufficient_quota", "credit_balance_exhausted", "project_spend_limit_exceeded", "quota_exceeded"])
def test_billing_limits_are_not_retried(fake_http, tmp_path, pauses, code):
    fake_http["script"].extend([FakeResponse(429, {"error": {"code": code, "message": "limit reached"}}), FakeResponse(200, completed())])
    result = run_job(tmp_path)
    assert result["status"] == "failed" and code in result["error"]
    assert len(fake_http["requests"]) == 1 and pauses == []


def test_non_retryable_client_error_fails_once(fake_http, tmp_path):
    fake_http["script"].append(FakeResponse(400, {"error": {"code": "invalid_request_error", "message": "bad input"}}))
    result = run_job(tmp_path)
    assert result["status"] == "failed" and "invalid_request_error" in result["error"]
    assert len(fake_http["requests"]) == 1


def test_unauthorized_is_not_retried(fake_http, tmp_path, pauses):
    fake_http["script"].extend([FakeResponse(401, {"error": {"code": "invalid_api_key", "message": "bad key"}}), FakeResponse(200, completed())])
    result = run_job(tmp_path)
    assert result["status"] == "failed" and len(fake_http["requests"]) == 1 and pauses == []


@pytest.mark.parametrize("retry_after, delay", [("2", 2.0), ("120", 60.0)])
def test_retry_after_is_honored_and_capped_at_sixty_seconds(fake_http, tmp_path, pauses, retry_after, delay):
    fake_http["script"].extend([
        FakeResponse(429, {"error": {"code": "rate_limit_exceeded", "message": "slow down"}}, {"Retry-After": retry_after}),
        FakeResponse(200, completed()),
    ])
    assert run_job(tmp_path)["status"] == "succeeded"
    assert pauses == [delay]


def test_retry_beyond_deadline_fails_with_timeout(fake_http, tmp_path):
    fake_http["script"].extend([
        FakeResponse(429, {"error": {"code": "rate_limit_exceeded", "message": "slow down"}}, {"Retry-After": "60"}),
        FakeResponse(200, completed()),
    ])
    result = run_job(tmp_path)  # 60 second pause cannot fit in the 30 second budget
    assert result["status"] == "failed" and "remaining time" in result["error"]
    assert len(fake_http["requests"]) == 1


def test_connection_resets_are_retried_then_fail(fake_http, tmp_path, pauses):
    fake_http["script"].extend([ConnectionResetError("reset by peer") for _ in range(4)])
    result = run_job(tmp_path)
    assert result["status"] == "failed" and "reset by peer" in result["error"]
    assert len(fake_http["requests"]) == 4 and len(pauses) == 3


def test_cancel_during_retry_pause_stops_retrying(fake_http, tmp_path):
    agent = autonomy_responses.ResponsesAgent()
    fake_http["on_response"] = agent.cancel_all
    fake_http["script"].extend([
        FakeResponse(429, {"error": {"code": "rate_limit_exceeded", "message": "slow down"}}, {"Retry-After": "5"}),
        FakeResponse(200, completed()),
    ])
    result = run_job(tmp_path, agent=agent)
    assert result["status"] == "failed" and result["error"] == "operation cancelled"
    assert result["cancelled"] is True
    assert len(fake_http["requests"]) == 1


def test_cancel_before_send_makes_no_request(fake_http, tmp_path):
    agent = autonomy_responses.ResponsesAgent()
    agent.cancel_all()
    result = run_job(tmp_path, agent=agent)
    assert result["status"] == "failed" and result["error"] == "operation cancelled"
    assert result["cancelled"] is True
    assert fake_http["requests"] == []


def test_cancel_shuts_down_active_socket(fake_http, tmp_path):
    agent = autonomy_responses.ResponsesAgent()
    fake_http["on_response"] = agent.cancel_all
    fake_http["script"].append(OSError("socket closed"))
    result = run_job(tmp_path, agent=agent)
    assert result["status"] == "failed" and result["error"] == "socket closed" and result["cancelled"] is True


def test_incomplete_200_processed_after_cancel_keeps_its_real_message(fake_http, tmp_path):
    agent = autonomy_responses.ResponsesAgent()
    fake_http["on_response"] = agent.cancel_all
    incomplete = {"id": "resp_2", "status": "incomplete", "model": _MODEL,
                  "incomplete_details": {"reason": "max_output_tokens"}, "output": [],
                  "usage": {"input_tokens": 3, "output_tokens": 4, "total_tokens": 7}}
    fake_http["script"].append(FakeResponse(200, incomplete))
    result = run_job(tmp_path, agent=agent)
    assert result["status"] == "failed" and "response incomplete" in result["error"]
    assert "cancelled" not in result
    [sock] = fake_http["sockets"]
    assert ("shutdown", socket.SHUT_RDWR) in sock.calls and "close" in sock.calls


def test_genuine_socket_error_without_a_cancel_is_not_flagged_cancelled(fake_http, tmp_path):
    fake_http["script"].append(OSError("socket closed"))
    result = run_job(tmp_path)
    assert result["status"] == "failed" and result["error"] == "socket closed"
    assert "cancelled" not in result


def test_cancel_during_connect_is_not_ignored(fake_http, tmp_path):
    agent = autonomy_responses.ResponsesAgent()
    fake_http["on_request"] = agent.cancel_all
    fake_http["script"].append(FakeResponse(200, completed()))
    result = run_job(tmp_path, agent=agent)
    assert result["status"] == "failed" and result["error"] == "operation cancelled"
    assert result["cancelled"] is True
    assert fake_http["requests"] == []


def test_cancel_after_response_writes_no_artifacts(fake_http, tmp_path):
    agent = autonomy_responses.ResponsesAgent()
    fake_http["on_response"] = agent.cancel_all
    fake_http["script"].append(FakeResponse(200, completed()))
    result = run_job(tmp_path, agent=agent)
    assert result["status"] == "failed" and result["error"] == "operation cancelled"
    assert result["cancelled"] is True
    assert list((tmp_path / "out").iterdir()) == []


@pytest.mark.parametrize("body", [{"error": "busy"}, {"error": ["x"]}, [], "busy"])
def test_non_object_error_field_fails_the_run(fake_http, tmp_path, body):
    fake_http["script"].append(FakeResponse(400, body))
    result = run_job(tmp_path)
    assert result["status"] == "failed" and "OpenAI request failed (400" in result["error"]


def test_quota_error_type_is_not_retried(fake_http, tmp_path, pauses):
    fake_http["script"].extend([FakeResponse(429, {"error": {"type": "insufficient_quota", "code": None, "message": "no credit"}}),
                                FakeResponse(200, completed())])
    result = run_job(tmp_path)
    assert result["status"] == "failed" and len(fake_http["requests"]) == 1 and pauses == []


def test_echoed_effort_or_store_mismatch_fails(fake_http, tmp_path):
    fake_http["script"].append(FakeResponse(200, {**completed(), "reasoning": {"effort": "low"}}))
    assert run_job(tmp_path)["status"] == "failed"
    fake_http["script"].append(FakeResponse(200, {**completed(), "store": True}))
    assert run_job(tmp_path)["status"] == "failed"


def test_echoed_effort_and_store_are_recorded(fake_http, tmp_path):
    fake_http["script"].append(FakeResponse(200, {**completed(), "reasoning": {"effort": "high"}, "store": False}))
    result = run_job(tmp_path)
    assert result["status"] == "succeeded"
    assert result["events"][0]["reasoning_effort"] == "high" and result["events"][0]["store"] is False


def test_user_agent_falls_back_when_package_metadata_is_missing(fake_http, tmp_path, monkeypatch):
    def missing(name):
        raise autonomy_responses.PackageNotFoundError(name)

    monkeypatch.setattr(autonomy_responses, "version", missing)
    fake_http["script"].append(FakeResponse(200, completed()))
    assert run_job(tmp_path)["status"] == "succeeded"
    assert fake_http["requests"][0]["headers"]["User-Agent"] == "mentat"


def test_model_mismatch_fails_without_artifacts(fake_http, tmp_path):
    fake_http["script"].append(FakeResponse(200, completed(model="gpt-5.5")))
    result = run_job(tmp_path, purpose="discriminator")
    assert result["status"] == "failed" and "does not match" in result["error"]
    assert not list((tmp_path / "out").glob("responses-*"))


def test_dated_snapshot_of_pinned_model_is_accepted(fake_http, tmp_path):
    fake_http["script"].append(FakeResponse(200, completed(model=_MODEL + "-2026-11-01")))
    assert run_job(tmp_path)["status"] == "succeeded"


def test_missing_key_names_both_sources(monkeypatch, tmp_path):
    monkeypatch.delenv("OPENAI_API_KEY", raising=False)
    monkeypatch.setenv("MENTAT_OPENAI_ENV_FILE", str(tmp_path / "missing.env"))
    result = run_job(tmp_path)
    assert result["status"] == "failed"
    assert "OPENAI_API_KEY" in result["error"] and str(tmp_path / "missing.env") in result["error"]


def test_environment_key_wins_over_key_file(monkeypatch, tmp_path, fake_http):
    monkeypatch.setenv("MENTAT_OPENAI_ENV_FILE", str(write_key_file(tmp_path / "openai.env")))
    assert autonomy_responses.key_status() == {"present": True, "source": "env"}
    fake_http["script"].append(FakeResponse(200, completed()))
    run_job(tmp_path)
    assert fake_http["requests"][0]["headers"]["Authorization"] == f"Bearer {KEY}"


def test_blank_environment_key_falls_back_to_key_file(monkeypatch, tmp_path, fake_http):
    monkeypatch.setenv("OPENAI_API_KEY", "   ")
    monkeypatch.setenv("MENTAT_OPENAI_ENV_FILE", str(write_key_file(tmp_path / "openai.env")))
    assert autonomy_responses.key_status() == {"present": True, "source": "file"}


def test_default_key_file_is_read_from_home(monkeypatch, tmp_path, fake_http):
    home = tmp_path / "home"
    write_key_file(home / ".config" / "mentat" / "openai.env", f'OPENAI_API_KEY="{FILE_KEY}"\n')
    monkeypatch.setenv("HOME", str(home))
    monkeypatch.delenv("MENTAT_OPENAI_ENV_FILE")
    monkeypatch.delenv("OPENAI_API_KEY")
    fake_http["script"].append(FakeResponse(200, completed()))
    assert run_job(tmp_path)["status"] == "succeeded"
    assert fake_http["requests"][0]["headers"]["Authorization"] == f"Bearer {FILE_KEY}"


def test_configured_key_file_does_not_fall_back_to_home(monkeypatch, tmp_path, fake_http):
    write_key_file(tmp_path / "home" / ".config" / "mentat" / "openai.env")
    missing = tmp_path / "missing.env"
    monkeypatch.setenv("HOME", str(tmp_path / "home"))
    monkeypatch.setenv("MENTAT_OPENAI_ENV_FILE", str(missing))
    monkeypatch.delenv("OPENAI_API_KEY")
    status = autonomy_responses.key_status()
    assert status["present"] is False and str(missing) in status["error"]
    assert run_job(tmp_path)["status"] == "failed" and fake_http["requests"] == []


@pytest.mark.parametrize("line", [f"OPENAI_API_KEY={FILE_KEY}", f"OPENAI_API_KEY='{FILE_KEY}'", f'OPENAI_API_KEY="{FILE_KEY}"'])
def test_key_file_value_may_be_quoted(monkeypatch, tmp_path, fake_http, line):
    monkeypatch.delenv("OPENAI_API_KEY")
    monkeypatch.setenv("MENTAT_OPENAI_ENV_FILE", str(write_key_file(tmp_path / "openai.env", f"# local key\n{line}\n")))
    assert autonomy_responses.key_status() == {"present": True, "source": "file"}
    fake_http["script"].append(FakeResponse(200, completed()))
    run_job(tmp_path)
    assert fake_http["requests"][0]["headers"]["Authorization"] == f"Bearer {FILE_KEY}"


@pytest.mark.parametrize("mode", [0o640, 0o604])
def test_key_file_readable_by_group_or_other_is_rejected(monkeypatch, tmp_path, fake_http, mode):
    monkeypatch.delenv("OPENAI_API_KEY")
    monkeypatch.setenv("MENTAT_OPENAI_ENV_FILE", str(write_key_file(tmp_path / "openai.env", mode=mode)))
    status = autonomy_responses.key_status()
    assert status["present"] is False and "chmod 600" in status["error"]
    assert FILE_KEY not in json.dumps(status)
    assert run_job(tmp_path)["status"] == "failed" and fake_http["requests"] == []


def test_symlinked_key_file_is_rejected(monkeypatch, tmp_path, fake_http):
    link = tmp_path / "openai.env"
    link.symlink_to(write_key_file(tmp_path / "real.env"))
    monkeypatch.delenv("OPENAI_API_KEY")
    monkeypatch.setenv("MENTAT_OPENAI_ENV_FILE", str(link))
    status = autonomy_responses.key_status()
    assert status["present"] is False and "cannot open" in status["error"]
    assert FILE_KEY not in json.dumps(status)
    assert run_job(tmp_path)["status"] == "failed" and fake_http["requests"] == []


def test_key_file_must_be_private(monkeypatch, tmp_path, fake_http):
    key_file = tmp_path / "openai.env"
    key_file.write_text(f"OPENAI_API_KEY=\"{KEY}\"\n")
    monkeypatch.delenv("OPENAI_API_KEY")
    monkeypatch.setenv("MENTAT_OPENAI_ENV_FILE", str(key_file))
    os.chmod(key_file, 0o644)
    status = autonomy_responses.key_status()
    assert status["present"] is False and "chmod 600" in status["error"]
    assert "chmod 600" in run_job(tmp_path)["error"]
    os.chmod(key_file, 0o600)
    fake_http["script"].append(FakeResponse(200, completed()))
    assert autonomy_responses.key_status() == {"present": True, "source": "file"}
    assert run_job(tmp_path)["status"] == "succeeded"
    assert fake_http["requests"][0]["headers"]["Authorization"] == f"Bearer {KEY}"


def test_key_is_redacted_from_errors(fake_http, tmp_path):
    fake_http["script"].append(FakeResponse(401, {"error": {"code": "invalid_api_key", "message": f"incorrect key {KEY}"}}))
    result = run_job(tmp_path)
    assert result["status"] == "failed"
    assert KEY not in result["error"] and "[redacted]" in result["error"]


def test_key_is_absent_from_success_result_and_artifacts(fake_http, tmp_path):
    fake_http["script"].append(FakeResponse(200, completed()))
    result = run_job(tmp_path)
    assert KEY not in json.dumps(result)
    for artifact in (tmp_path / "out").iterdir():
        assert KEY not in artifact.read_text()


def test_provider_sk_tokens_in_errors_are_redacted(fake_http, tmp_path):
    message = "bad key sk-proj-AbCdEf1234567890 in request"
    fake_http["script"].append(FakeResponse(400, {"error": {"code": "invalid_request_error", "message": message}}))
    result = run_job(tmp_path)
    assert "sk-proj-AbCdEf1234567890" not in result["error"] and "[redacted]" in result["error"]


def test_configured_key_is_redacted_even_without_sk_prefix(monkeypatch, tmp_path, fake_http):
    monkeypatch.setenv("OPENAI_API_KEY", "plainsecretvalue")
    fake_http["script"].append(FakeResponse(400, {"error": {"code": "invalid_request_error", "message": "echo plainsecretvalue"}}))
    result = run_job(tmp_path)
    assert "plainsecretvalue" not in result["error"] and "[redacted]" in result["error"]


def test_key_prefix_at_truncation_boundary_is_redacted(fake_http, tmp_path):
    message = "a" * 490 + KEY
    fake_http["script"].append(FakeResponse(400, {"error": {"code": "invalid_request_error", "message": message}}))
    result = run_job(tmp_path)
    assert KEY[:10] not in result["error"]


def test_key_with_non_ascii_characters_is_rejected_without_echo(monkeypatch, tmp_path, fake_http):
    monkeypatch.setenv("OPENAI_API_KEY", "sk-test-\u00e9\u00e9\u00e9abcdef")
    result = run_job(tmp_path)
    assert result["status"] == "failed" and "not allowed in a request header" in result["error"]
    assert "\u00e9" not in result["error"] and fake_http["requests"] == []


def test_fifo_key_file_is_refused_without_blocking(monkeypatch, tmp_path):
    fifo = tmp_path / "openai.env"
    os.mkfifo(fifo)
    monkeypatch.delenv("OPENAI_API_KEY", raising=False)
    monkeypatch.setenv("MENTAT_OPENAI_ENV_FILE", str(fifo))
    status = autonomy_responses.key_status()
    assert status["present"] is False and "chmod 600" in status["error"]


@pytest.mark.parametrize("output, code, expected", [
    ("Logged in using ChatGPT", 0, "chatgpt"),
    ("Logged in using ChatGPT", 1, "none"),
    ("Logged in using an API key - sk-proj-abc", 0, "api key"),
    ("Not logged in", 0, "none"),
])
def test_codex_login_mode_requires_exit_zero_and_reads_the_exact_status(monkeypatch, output, code, expected):
    monkeypatch.setattr(autonomy_runtime.process, "run", lambda argv, **kwargs: (code, output.encode(), b""))
    assert autonomy_runtime._codex_login_mode({}) == expected


def test_codex_backend_refuses_api_key_login_and_drops_api_keys(monkeypatch, tmp_path):
    monkeypatch.setenv("OPENAI_API_KEY", KEY)
    seen = {}

    def fake_run(argv, **kwargs):
        if argv[1:] == ["--version"]:
            return 0, ("codex-cli " + autonomy_runtime.CODEX_VERSION).encode(), b""
        seen.update(kwargs["env"])
        return 0, b"Logged in using an API key", b""

    monkeypatch.setattr(autonomy_runtime.process, "run", fake_run)
    job = {"payload": {"prompt": "review", "purpose": "generator"}}
    result = autonomy_runtime.CodexAgent().run(tmp_path, job, tmp_path / "out", timeout_seconds=5)
    assert result["status"] == "failed" and "requires ChatGPT sign-in" in result["error"]
    assert result["backend"] == "codex"
    assert "OPENAI_API_KEY" not in seen and "CODEX_API_KEY" not in seen
