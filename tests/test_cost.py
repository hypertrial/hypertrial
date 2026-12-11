import json
import threading
import time

import pytest

from hypertrial import cost, pricing

MODEL = "claude-haiku-5-5"
SCHEMA = {"type": "object", "properties": {"findings": {"type": "array"}}}
SCHEMA_BYTES = len(json.dumps(SCHEMA).encode("utf-8"))


def usage(input_tokens, output_tokens):
    return {
        "input_tokens": input_tokens,
        "output_tokens": output_tokens,
        "cache_creation_input_tokens": 0,
        "cache_read_input_tokens": 0,
    }


def succeeded(input_tokens=10, output_tokens=10):
    return {
        "status": "succeeded",
        "answer": "{}",
        "events": [{"usage": usage(input_tokens, output_tokens)}],
        "session_id": "msg_1",
        "model": MODEL,
        "backend": "claude",
    }


class FakeAgent:
    """Stands in for ClaudeAgent: every run is answered by respond(prompt, max_tokens)."""

    def __init__(self, respond, model=MODEL):
        self.model = model
        self.respond = respond
        self.calls = 0
        self.lock = threading.Lock()

    def run(self, prompt, schema, *, timeout_seconds, max_tokens):
        with self.lock:
            self.calls += 1
        return self.respond(prompt, max_tokens)

    def cancel_all(self):
        pass


def make_cap(agent, cap, spent=0, stopping=lambda: False):
    stops = []
    return cost.CostCap(agent, cap, lambda: stops.append(1), stopping, spent=spent), stops


def reservation_dollars(prompt, max_tokens, model=MODEL):
    return cost._reservation(model, prompt, SCHEMA, max_tokens) / pricing.UNITS_PER_DOLLAR


def call(cap, prompt="review", max_tokens=1000):
    return cap.run(prompt, SCHEMA, timeout_seconds=30, max_tokens=max_tokens)


def test_a_small_cap_allows_a_small_call():
    agent = FakeAgent(lambda prompt, max_tokens: succeeded())
    cap, stops = make_cap(agent, 0.01)
    assert call(cap, max_tokens=1000)["status"] == "succeeded"
    assert agent.calls == 1 and stops == []
    assert cap.spent_dollars == pytest.approx((10 * 2 + 10 * 10) / pricing.UNITS_PER_DOLLAR)


def test_a_call_whose_reservation_exceeds_the_cap_is_refused_and_stops_the_run():
    agent = FakeAgent(lambda prompt, max_tokens: succeeded())
    cap, stops = make_cap(agent, 0.001)
    result = call(cap, max_tokens=128000)
    assert result["status"] == "failed" and result["error"] == "cost cap reached"
    assert result["model"] == MODEL
    assert agent.calls == 0 and stops == [1]
    assert call(cap)["error"] == "cost cap reached"
    assert stops == [1]  # the stop is recorded once


def test_the_reservation_is_derived_from_the_prompt_bytes_and_the_model():
    assert reservation_dollars("x" * 1000, 500) == pytest.approx(
        ((1000 + SCHEMA_BYTES) * 2 + 500 * 10) / pricing.UNITS_PER_DOLLAR
    )
    assert reservation_dollars("é" * 100, 0) == pytest.approx(
        (200 + SCHEMA_BYTES) * 2 / pricing.UNITS_PER_DOLLAR
    )
    assert reservation_dollars("x", 1000, model="claude-opus-5-5") > reservation_dollars("x", 1000)


def test_settled_spend_plus_reservations_never_exceed_the_cap_under_concurrency():
    cap_units = 1_000_000  # 0.05 dollars
    results, outcomes = [], []
    lock = threading.Lock()

    def respond(prompt, max_tokens):
        # The reservation is already held here, so the invariant is checked with it included.
        with lock:
            assert cap._spent_units + cap._reserved_units <= cap_units
        time.sleep(0.002)  # keeps several calls in flight at once
        return succeeded(input_tokens=5000, output_tokens=2000)

    agent = FakeAgent(respond)
    cap, _ = make_cap(agent, 0.05)

    def worker():
        for _ in range(8):
            result = call(cap, prompt="x" * 5000, max_tokens=2000)
            with lock:
                results.append(result["status"])
                outcomes.append(result.get("error"))

    threads = [threading.Thread(target=worker) for _ in range(16)]
    for thread in threads:
        thread.start()
    for thread in threads:
        thread.join(60)
    assert not any(thread.is_alive() for thread in threads)
    assert len(results) == 128
    succeeded_calls = results.count("succeeded")
    assert 0 < succeeded_calls < 128
    assert set(outcomes) - {None} == {"cost cap reached"}
    assert cap.spent_dollars <= 0.05
    assert cap.spent_dollars == pytest.approx(succeeded_calls * 30000 / pricing.UNITS_PER_DOLLAR)
    assert cap._in_flight == 0 and cap._reserved_units == 0


def test_a_failed_call_that_was_sent_is_charged_its_reported_usage():
    refused = {
        "status": "failed",
        "error": "refusal: cyber",
        "events": [],
        "session_id": None,
        "model": MODEL,
        "backend": "claude",
        "usage": usage(10000, 500),
    }
    cap, stops = make_cap(FakeAgent(lambda prompt, max_tokens: refused), 1.0)
    result = call(cap)
    assert result == refused
    assert cap.spent_dollars == pytest.approx((10000 * 2 + 500 * 10) / pricing.UNITS_PER_DOLLAR)
    assert stops == []


def test_a_call_that_raises_settles_once_at_its_reservation():
    def boom(prompt, max_tokens):
        raise RuntimeError("boom")

    cap, stops = make_cap(FakeAgent(boom), 1.0)
    with pytest.raises(RuntimeError, match="boom"):
        call(cap, max_tokens=1000)
    assert cap.spent_dollars == pytest.approx(reservation_dollars("review", 1000))
    assert cap._in_flight == 0 and cap._reserved_units == 0
    assert stops == [1] and cap.reason == "agent call raised"


def test_a_base_exception_still_settles_exactly_once():
    def interrupt(prompt, max_tokens):
        raise KeyboardInterrupt

    cap, stops = make_cap(FakeAgent(interrupt), 1.0)
    with pytest.raises(KeyboardInterrupt):
        call(cap, max_tokens=1000)
    assert cap.spent_dollars == pytest.approx(reservation_dollars("review", 1000))
    assert cap._in_flight == 0 and cap._reserved_units == 0
    assert stops == [1] and cap.reason == "agent call raised"


def test_unknown_usage_settles_at_the_reservation_and_stops_the_run():
    unknown = {"status": "failed", "error": "stream ended", "events": [], "usage_unknown": True}
    cap, stops = make_cap(FakeAgent(lambda prompt, max_tokens: unknown), 1.0)
    result = call(cap, max_tokens=1000)
    assert result["status"] == "failed" and result["error"] == "usage unknown"
    assert cap.spent_dollars == pytest.approx(reservation_dollars("review", 1000))
    assert stops == [1]


def test_partial_usage_of_a_cut_call_is_charged_at_the_reservation_not_less():
    cut = {
        "status": "failed",
        "error": "connection reset",
        "events": [],
        "usage": usage(3, 1),
        "usage_unknown": True,
    }
    cap, _ = make_cap(FakeAgent(lambda prompt, max_tokens: cut), 1.0)
    assert call(cap, max_tokens=1000)["error"] == "usage unknown"
    assert cap.spent_dollars == pytest.approx(reservation_dollars("review", 1000))


def test_a_call_cut_short_by_our_own_stop_is_returned_not_judged():
    cancelled = {
        "status": "failed",
        "error": "operation cancelled",
        "events": [],
        "cancelled": True,
        "usage_unknown": True,
    }
    cap, _ = make_cap(FakeAgent(lambda prompt, max_tokens: cancelled), 1.0, stopping=lambda: True)
    assert call(cap, max_tokens=1000) == cancelled


def test_a_resumed_run_starts_from_its_prior_spend():
    agent = FakeAgent(lambda prompt, max_tokens: succeeded(input_tokens=100, output_tokens=100))
    cap, _ = make_cap(agent, 0.01, spent=0.0099)
    assert cap.spent_dollars == pytest.approx(0.0099)
    assert call(cap, max_tokens=100)["status"] == "succeeded"
    assert cap.spent_dollars == pytest.approx(0.0099 + (100 * 2 + 100 * 10) / 2e7)
    assert call(cap, max_tokens=100000)["error"] == "cost cap reached"
    assert agent.calls == 1


def test_a_resumed_run_at_or_over_the_cap_makes_no_call():
    agent = FakeAgent(lambda prompt, max_tokens: succeeded())
    cap, stops = make_cap(agent, 0.5, spent=0.5)
    assert call(cap, max_tokens=1)["error"] == "cost cap reached"
    assert agent.calls == 0 and stops == [1]


def test_a_negative_prior_spend_is_refused():
    with pytest.raises(ValueError, match="spent must not be negative"):
        make_cap(FakeAgent(lambda prompt, max_tokens: succeeded()), 1.0, spent=-0.01)
