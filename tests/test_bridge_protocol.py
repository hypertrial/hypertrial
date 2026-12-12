"""serve(): the stdio framing, the request envelope, the error codes and the owner-only state directory."""

import io
import json

import pytest

from hypertrial.bridge import MAX_MESSAGE, serve


@pytest.fixture
def state(tmp_path):
    path = tmp_path / "state"
    path.mkdir(mode=0o700)
    return path


def exchange(state, *lines: bytes) -> list[dict]:
    output = io.BytesIO()
    serve(state, io.BytesIO(b"".join(lines)), output)
    return [json.loads(line) for line in output.getvalue().splitlines()]


def test_initialize_answers_with_protocol_three(state):
    [response] = exchange(state, b'{"id":1,"method":"initialize","params":{"protocol":3}}\n')
    assert response["id"] == 1 and response["result"]["protocol"] == 3


def test_an_oversized_frame_is_refused_and_the_next_request_still_runs(state):
    oversized = b"x" * (MAX_MESSAGE + 10) + b"\n"
    refused, answered = exchange(
        state, oversized, b'{"id":1,"method":"initialize","params":{"protocol":3}}\n'
    )
    assert refused == {
        "id": None,
        "error": {"code": "invalid_request", "message": "Invalid or oversized request"},
    }
    assert answered["id"] == 1 and "result" in answered


def test_an_unknown_method_is_unsupported(state):
    [response] = exchange(state, b'{"id":2,"method":"nope","params":{}}\n')
    assert response["error"]["code"] == "unsupported" and response["id"] == 2


def test_unknown_params_are_an_invalid_request(state):
    [response] = exchange(state, b'{"id":3,"method":"runner.stop","params":{"x":1}}\n')
    assert response["error"] == {
        "code": "invalid_request",
        "message": "Unexpected method parameters",
    }


@pytest.mark.parametrize(
    "line",
    [
        b"not json\n",
        b"[]\n",
        b'{"id":4,"method":"runner.status"}\n',
        b'{"id":4,"method":"runner.status","params":{},"extra":1}\n',
        b'{"id":true,"method":"runner.status","params":{}}\n',
        b'{"id":4,"method":7,"params":{}}\n',
    ],
)
def test_a_malformed_envelope_is_an_invalid_request(state, line):
    [response] = exchange(state, line)
    assert response["error"]["code"] == "invalid_request"


def test_an_unknown_operation_is_not_found_without_the_state_path(state):
    [response] = exchange(
        state, b'{"id":5,"method":"operation.get","params":{"operationId":"nope"}}\n'
    )
    assert response["error"] == {"code": "not_found", "message": "Unknown operation"}
    assert str(state) not in json.dumps(response)


def test_a_state_directory_that_is_not_owner_only_is_refused(tmp_path):
    state = tmp_path / "state"
    state.mkdir(mode=0o755)
    state.chmod(0o755)
    [response] = exchange(
        state, b'{"id":6,"method":"operation.get","params":{"operationId":"x"}}\n'
    )
    assert response["error"]["code"] == "invalid_request"
