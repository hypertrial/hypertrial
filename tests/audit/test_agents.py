"""ClaudeBackend's answer handling through a fake agent, and FakeBackend's script rules."""

import pytest

from hypertrial import cost
from hypertrial.audit.agents import AgentStop, ClaudeBackend, FakeBackend

MODEL = "claude-haiku-5-5"
SCHEMA = {"type": "object"}


def succeeded(answer):
    return {
        "status": "succeeded",
        "answer": answer,
        "events": [
            {
                "usage": {
                    "input_tokens": 1000,
                    "output_tokens": 100,
                    "cache_creation_input_tokens": 0,
                    "cache_read_input_tokens": 0,
                }
            }
        ],
        "session_id": "msg_1",
        "model": MODEL,
        "backend": "claude",
    }


class FakeAgent:
    def __init__(self, result):
        self.model = MODEL
        self.result = result
        self.prompts = []

    def run(self, prompt, schema, *, timeout_seconds, max_tokens):
        self.prompts.append(prompt)
        return self.result

    def cancel_all(self):
        pass


def backend_for(result, calls):
    agent = FakeAgent(result)
    cap = cost.CostCap(agent, 5.0, lambda: None, lambda: False)
    return ClaudeBackend(MODEL, cap, on_call=calls.append), agent


def test_a_valid_answer_is_parsed_and_the_call_is_journaled_with_its_cost():
    calls = []
    backend, agent = backend_for(succeeded('{"ok": true}'), calls)

    answer = backend.ask(
        "discriminator", "qualify_cas", {"artifact": "cas"}, SCHEMA, parse=lambda a: a["ok"]
    )

    assert answer is True
    assert calls == [
        {
            "role": "discriminator",
            "task": "qualify_cas",
            "model": MODEL,
            "cost": pytest.approx(backend.spent_dollars),
            "status": "succeeded",
        }
    ]
    assert agent.prompts[0].startswith("You are an independent Discriminator.")
    assert '"artifact":"cas"' in agent.prompts[0]


def test_an_answer_that_fails_its_parse_is_an_agent_stop_naming_the_task():
    backend, _ = backend_for(succeeded('{"ok": "yes"}'), [])

    def strict(answer):
        raise ValueError("ok must be a boolean")

    with pytest.raises(AgentStop, match="invalid answer for draft_cas"):
        backend.ask("generator", "draft_cas", {}, SCHEMA, parse=strict)


@pytest.mark.parametrize("answer", ["not json", "[1, 2]"])
def test_an_answer_that_is_not_a_json_object_is_an_agent_stop(answer):
    backend, _ = backend_for(succeeded(answer), [])

    with pytest.raises(AgentStop, match="invalid answer for draft_cas"):
        backend.ask("generator", "draft_cas", {}, SCHEMA)


def test_a_refused_call_is_an_agent_stop_with_the_reason_and_is_journaled_at_no_cost():
    calls = []
    refusal = {"status": "failed", "error": "refusal: none", "events": [], "session_id": None}
    backend, _ = backend_for(refusal, calls)

    with pytest.raises(AgentStop, match="refusal: none"):
        backend.ask("generator", "draft_cas", {}, SCHEMA)
    assert calls[0]["status"] == "failed" and calls[0]["cost"] == 0


def test_a_call_over_the_cap_is_refused_before_it_is_sent():
    agent = FakeAgent(succeeded("{}"))
    cap = cost.CostCap(agent, 0.0001, lambda: None, lambda: False)
    backend = ClaudeBackend(MODEL, cap)

    with pytest.raises(AgentStop):  # the refusal's wording belongs to CostCap
        backend.ask("generator", "draft_cas", {"big": "x" * 10_000}, SCHEMA)
    assert agent.prompts == []


def test_fake_backend_consumes_a_list_in_order_and_raises_its_stops():
    backend = FakeBackend({"draft": [{"n": 1}, AgentStop("no key")]})

    assert backend.ask("generator", "draft", {}, {}) == {"n": 1}
    with pytest.raises(AgentStop, match="no key"):
        backend.ask("generator", "draft", {}, {})
    with pytest.raises(AssertionError, match="no scripted answer left"):
        backend.ask("generator", "draft", {}, {})
    assert [call.task for call in backend.calls] == ["draft", "draft", "draft"]


def test_fake_backend_names_a_task_it_was_never_scripted_for():
    with pytest.raises(AssertionError, match="no scripted answer for 'missing'"):
        FakeBackend({}).ask("generator", "missing", {}, {})


def test_fake_backend_charges_each_call_and_stops_after_cancel():
    backend = FakeBackend({"draft": {"ok": True}}, spent=1.0, cost_per_call=0.5)

    backend.ask("generator", "draft", {}, {})
    backend.cancel_all()

    assert backend.spent_dollars == pytest.approx(1.5)
    with pytest.raises(AgentStop, match="operation cancelled"):
        backend.ask("generator", "draft", {}, {})
