"""The ordering invariants of an audit's progress.jsonl events (H2 amendment, "Events").

tests/test_audit_run.py uses assert_ordered and assert_handover on the events themselves. The Duke integration test
(duke/tests/unit/mentat-run-integration.test.ts, assertOrdered) mirrors only the part its notifications carry: each
audit's status moves forward to one terminal state, byte counts never shrink, and no queue view puts the second audit
ahead of the first. Invariants 1 to 7 are checked only here, so keep the mirror to what the notifications carry.
"""

PHASES = ["waiting_for_runner", "preflight", "snapshot", "session", "report", "finished"]


def assert_ordered(events: list[dict]) -> None:
    """Invariants 1 to 6 for one audit's complete event list, from the first line to the exit."""
    assert [event["seq"] for event in events] == list(range(1, len(events) + 1))  # 1
    assert events[0]["type"] == "phase" and events[0]["name"] == "waiting_for_runner"  # 2
    names = [event["name"] for event in events if event["type"] == "phase"]
    assert names == [name for name in PHASES if name in names]  # 3: in order, and no phase repeats
    first = {name: next(i for i, e in enumerate(events) if e["type"] == "phase" and e["name"] == name) for name in names}
    preflight = first.get("preflight", len(events))
    assert all(i < preflight for i, e in enumerate(events) if e["type"] == "queue")  # 4
    session = first.get("session", len(events))
    assert all(i > session for i, e in enumerate(events) if e["type"] == "job")  # 5
    assert [i for i, e in enumerate(events) if e["type"] == "exit"] == [len(events) - 1]  # 6: one exit, last
    assert events[-2]["type"] == "phase" and events[-2]["name"] == "finished"
    usages = [i for i, e in enumerate(events) if e["type"] == "usage"]
    assert not usages or usages[-1] == len(events) - 3  # the final usage, when the run had a meter


def assert_handover(earlier: list[dict], later: list[dict]) -> None:
    """Invariant 7: the later audit's preflight is at or after the earlier audit's exit. The receipts' startedAt and
    finishedAt are compared by the caller, because they are written in another stamp format."""
    exit_at = next(event["at"] for event in earlier if event["type"] == "exit")
    preflight = next((event["at"] for event in later if event["type"] == "phase" and event["name"] == "preflight"), None)
    if preflight is not None:
        assert preflight >= exit_at
