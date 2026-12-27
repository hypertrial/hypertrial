"""Offline integration audit of fresh synthetic CLI network fixtures only."""

import json
import pathlib
import shutil
import subprocess
import sys
import tempfile

if not __debug__:
    raise RuntimeError("assertions must be enabled")
root = pathlib.Path(sys.argv[1]).resolve()
revs = json.loads((root / "revisions.json").read_text())
summary = json.loads((root / "summary.json").read_text())
assert (
    len(revs) == 8
    and len(set(revs)) == 8
    and len(summary) == 7
    and all(r["synthetic"] is True for r in summary)
)
exe = (
    pathlib.Path(sys.argv[2]).resolve()
    if len(sys.argv) == 3
    else pathlib.Path(__file__).resolve().parents[1] / "target" / "debug" / "hypertrial"
)
state = root / "state"


def head(i):
    return (
        (state / "targets" / "waiting-queue" / "revisions" / revs[i] / "HEAD")
        .read_text()
        .split()[0]
    )


def call(i, operation="get_guarantees", *, ok=True, tree=None, network=None, **rest):
    command = [
        str(exe),
        "api",
        str(state),
        "waiting-queue",
        revs[i],
        network or head(i),
        "--snapshot",
        str(root / "trees" / revs[i if tree is None else tree]),
    ]
    p = subprocess.run(
        command,
        input=json.dumps(dict(format="hypertrial-review/1", operation=operation, **rest)),
        text=True,
        capture_output=True,
        timeout=90,
    )
    assert (p.returncode == 0) == ok, (command, p.stderr, p.stdout[:160])
    if not ok:
        assert not p.stdout and json.loads(p.stderr).get("error")
        return
    d = json.loads(p.stdout)
    assert d["network"] == head(i) and d["revision"] == revs[i] and d["operation"] == operation
    assert d["owner_session"] is False and d["permitted_to_block"] is False
    return d


call(0, "replay_history", reason="write", ok=False)
call(0, "replay_history", network="b" * 64, ok=False)
for i, revision in enumerate(revs):
    report = call(i)
    replay = call(i, "replay_history")["data"]
    assert replay["basis"] == "stored_reports_only" and replay["rerun"] is False
    assert replay["older"] is None
    assert [e["revision"] for e in replay["entries"]] == revs[: i + 1]
    assert [e["network"] for e in replay["entries"]] == [head(k) for k in range(i + 1)]
    assert [e["findings"] for e in replay["entries"][1:]] == [
        entry["findings"] for entry in summary[:i]
    ]
    assert all(r not in json.dumps(replay) for r in revs[i + 1 :])
    data = report["data"]
    if i:
        assert data["previous"] == dict(network=head(i - 1), revision=revs[i - 1])
        assert summary[i - 1]["network"] == head(i) and summary[i - 1]["revision"] == revision
        assert summary[i - 1]["findings"] == len(data["findings"])
    assert call(i, "get_trust_graph")["data"] == data["trust"]
    for cid, path in data["trust"]["paths"].items():
        assert path["first_unestablished"] == "intent_to_claim"
        assert path["links"][-1]["status"] == "unverified"
        assert all(
            cid in data["trust"]["trusted_base"][key]["claims"] for key in path["dependencies"]
        )
    if i in {1, 2, 3, 4, 5, 7}:
        assert "missing_sources" in report["holds"]
        assert all(not c["approval_ready"] for c in data["claims"].values())
    if i == 6:
        # The fixture restores the original source after a multi-revision gap.
        assert "missing_sources" not in report["holds"]
        assert any(
            any(
                reason["reason"] == "prior_source_support_lost"
                for reason in c.get("continuity_break", {}).get("reasons", [])
            )
            for c in data["claims"].values()
        )
    policy = dict(
        revision=revision,
        network=head(i),
        threshold_usd="0.000001",
        budget_usd="0.000000",
        estimates=[
            dict(claim=cid, high_risk=True, expected_usd="0.000000") for cid in data["claims"]
        ],
    )
    planned = call(i, "plan_proofs", proof_policy=policy)
    assert planned["log"] == report["log"] and not planned["ledger"]
    result = planned["data"]
    assert result["authorized_to_execute"] is False and result["proofs_run"] == 0
    assert result["remaining_usd"] == result["reserved_usd"] == "0.000000"
    chosen = {row["claim"] for row in result["selected"]}
    assert chosen.isdisjoint(result["held"])
    assert chosen.union(result["held"]) == set(data["claims"])
    assert all(data["claims"][cid]["approval_ready"] for cid in chosen)
    if report["holds"]:
        assert not chosen
    if i == 0:
        call(i, "plan_proofs", proof_policy=dict(policy, network="a" * 64), ok=False)
        call(i, "plan_proofs", proof_policy=policy, reason="unexpected", ok=False)
        call(i, "plan_proofs", ok=False)
        call(i, "get_guarantees", proof_policy=policy, ok=False)
        call(i, "request_ruling", proof_policy=policy, ok=False)
    assert not report["ledger"] and data["claims"]
    assert all(not c["personal_approval"] for c in data["claims"].values())
    assert all(r not in json.dumps(report) for r in revs[i + 1 :])
    for cid, c in data["claims"].items():
        got = call(i, "get_evidence", claim=cid)["data"]
        assert c == got["claim"] and cid in got["records"]
        assert all(k == v["id"] and v["revision"] == revision for k, v in got["records"].items())
    print(i, head(i)[:12], len(data["claims"]), len(data["findings"]), report["holds"], flush=True)
call(1, ok=False, tree=0)
call(1, ok=False, network=head(0))
call(
    0,
    "approve",
    claim="clm-0001",
    reason="must refuse non-owner",
    expected_log=call(0)["log"],
    ok=False,
)
with tempfile.TemporaryDirectory() as d:
    state = shutil.copytree(state, pathlib.Path(d) / "state")
    before = call(1)
    proposal = dict(
        claim=next(iter(before["data"]["claims"])),
        expected_log=before["log"],
        reason="synthetic question",
    )
    created = call(1, "request_ruling", **proposal)
    assert len(created["ledger"]) == 1
    call(1, "request_ruling", ok=False, **proposal)
    assert not call(0)["ledger"]
    obj = next((state / "targets" / "waiting-queue" / "objects").glob("*/*.json"))
    obj.write_bytes(b"{}")
    call(1, ok=False)
print(
    "passed synthetic chronology, CLI/API evidence, stale pins, substituted source, decision authority, stale writes and object corruption"
)
