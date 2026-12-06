import json
from pathlib import Path

import pytest

from mentat import audit_scope, canonical
from mentat.autonomy_spec_scope import digest as specification_digest

SOURCE = "1" * 40
BASE = "2" * 40
HEAD = "3" * 40
OTHER_HEAD = "4" * 40
COMMANDS = [["make", "optimizer"], ["make", "evaluator"], ["make", "boundary"]]
WITNESS = "EXPR-002 original=division_by_zero optimized=0"
FILES = ["src/optimizer.rs", "src/evaluator.rs", "docs/contract.md"]
REQUIREMENTS = [
    {"id": f"ed468500-3c83-4dcf-837e-23d2c5f8ee{index:02d}", "statement": statement,
     "origin": "intended", "citations": [{"path": FILES[2]}]}
    for index, statement in enumerate(["Apply eligible rewrites", "Evaluate eager arithmetic", "Preserve the outcome"])
]


@pytest.fixture
def manifest(tmp_path):
    path = tmp_path / "scope.json"
    data = {
        "version": 1,
        "source_revision": SOURCE,
        "components": [
            {"id": "optimizer", "paths": [FILES[0]]},
            {"id": "evaluator", "paths": [FILES[1], FILES[2]]},
        ],
        "obligations": [
            {"id": "opt", "source": FILES[2], "components": ["optimizer"],
             "requirement_id": REQUIREMENTS[0]["id"], "statement": REQUIREMENTS[0]["statement"],
             "depends_on": [], "assumptions": [], "checks": [COMMANDS[0]]},
            {"id": "eval", "source": FILES[2], "components": ["evaluator"],
             "requirement_id": REQUIREMENTS[1]["id"], "statement": REQUIREMENTS[1]["statement"],
             "depends_on": [], "assumptions": [], "checks": [COMMANDS[1]]},
            {"id": "boundary", "source": FILES[2], "components": ["optimizer", "evaluator"],
             "requirement_id": REQUIREMENTS[2]["id"], "statement": REQUIREMENTS[2]["statement"],
             "depends_on": ["opt", "eval"], "assumptions": ["Eager integer arithmetic"], "checks": [COMMANDS[2]],
             "witness": {"command": COMMANDS[2], "exit_code": 19, "stdout_line": WITNESS}},
        ],
    }
    return path, data


def load(manifest):
    path, data = manifest
    path.write_text(json.dumps(data))
    return audit_scope.load_scope(path, source=SOURCE, paths=FILES, commands=COMMANDS)


def test_scope_pins_order_and_json(manifest):
    scope = load(manifest)
    assert scope.batches == ((FILES[0],), tuple(FILES[1:]))
    assert scope.paths == tuple(FILES)
    assert scope.digest == canonical.digest(scope.document)
    assert scope.plan_digest == canonical.digest(canonical.json_bytes(COMMANDS))


def test_manifest_must_be_a_regular_file():
    with pytest.raises(ValueError, match="manifest must be a regular file"):
        audit_scope.load_scope(Path("/dev/null"), source=SOURCE, paths=FILES, commands=COMMANDS)


@pytest.mark.parametrize("source", [".mentat/fas.json", ".mentat/workspace.json"])
def test_obligation_source_cannot_be_mutable_audit_state(manifest, source):
    path, data = manifest
    data["components"][0]["paths"].append(source)
    data["obligations"][0]["source"] = source
    path.write_text(json.dumps(data))
    with pytest.raises(ValueError, match="separate from mutable Audit state"):
        audit_scope.load_scope(path, source=SOURCE, paths=[*FILES, source], commands=COMMANDS)


@pytest.mark.parametrize("invalid", ["source", "component_path", "check", "dependency", "missing_component"])
def test_invalid_scope_is_refused(manifest, invalid):
    _, data = manifest
    if invalid == "source":
        data["source_revision"] = HEAD
    elif invalid == "component_path":
        data["components"][0]["paths"].append("elsewhere.rs")
    elif invalid == "check":
        data["obligations"][0]["checks"] = [["make", "unknown"]]
    elif invalid == "dependency":
        data["obligations"][2]["depends_on"] = ["boundary"]
    else:
        data["obligations"][2]["depends_on"] = ["opt"]
    with pytest.raises(ValueError):
        load(manifest)


def _record(head):
    checks = [
        {"command": argv, "head": head, "base": BASE, "status": "passed", "returncode": 0,
         "worker_result": {"revision": head, "status": "succeeded", "returncode": 0, "tools": {"rust": "pinned"}}}
        for argv in COMMANDS
    ]
    return {"id": "worker-evidence", "method": "local-audit-configured-checks", "head": head,
            "base": BASE, "checks": checks}


@pytest.fixture
def ledger(monkeypatch, manifest):
    scope = load(manifest)
    fas = {"requirements": REQUIREMENTS, "surfaces": [
        {"path": FILES[0], "status": "mapped", "requirement_ids": [REQUIREMENTS[0]["id"]]},
        {"path": FILES[1], "status": "mapped", "requirement_ids": [REQUIREMENTS[1]["id"]]},
        {"path": FILES[2], "status": "mapped", "requirement_ids": [REQUIREMENTS[1]["id"], REQUIREMENTS[2]["id"]]},
    ]}
    monkeypatch.setattr(audit_scope.gitio, "read_file", lambda *_: canonical.json_bytes(fas))
    monkeypatch.setattr(audit_scope.gitio, "read_files", lambda _repo, _rev, paths: ((path, b"contract") for path in paths))
    snapshot = {
        "session": {"id": "audit", "base": BASE, "status": "blocked"},
        "events": [
            {"kind": "session_started", "payload": {"audit_scope_digest": scope.digest,
                                                  "audit_plan_digest": scope.plan_digest}},
            {"kind": "fas_reviewed", "payload": {"head": HEAD, "decision_ids": ["a", "b"],
                                               "requirements": {item["id"]: specification_digest(item)
                                                                for item in REQUIREMENTS}}},
        ],
        "evidence": [_record(HEAD)],
    }
    return scope, snapshot


def report(ledger, tmp_path):
    scope, snapshot = ledger
    path = tmp_path / "composition.json"
    audit_scope.write_composition(path, scope, snapshot=snapshot, base=BASE, repo=tmp_path, session_id="audit")
    assert path.stat().st_mode & 0o777 == 0o600
    return json.loads(path.read_bytes())


def test_clean_current_configuration(ledger, tmp_path):
    result = report(ledger, tmp_path)
    assert result["checkpoint"] == HEAD
    assert [item["status"] for item in result["obligations"]] == ["pass"] * 3


@pytest.mark.parametrize("failure", ["stale", "missing", "reordered", "wrong_manifest", "missing_requirement", "fenced"])
def test_composition_does_not_use_wrong_evidence(ledger, tmp_path, failure):
    _, snapshot = ledger
    if failure == "stale":
        snapshot["evidence"] = [_record(OTHER_HEAD)]
    elif failure == "missing":
        snapshot["evidence"][0]["checks"][1]["worker_result"] = {}
    elif failure == "reordered":
        snapshot["evidence"][0]["checks"].reverse()
    elif failure == "wrong_manifest":
        snapshot["events"][0]["payload"]["audit_scope_digest"] = "stale"
    elif failure == "fenced":
        snapshot["decisions"] = [{"head": HEAD, "decision": "revise", "source_batch_id": "source-review"}]
    else:
        snapshot["events"][1]["payload"]["requirements"].clear()
    assert report(ledger, tmp_path)["obligations"][2]["status"] == "incomplete"


@pytest.mark.parametrize(("line", "expected"), [(WITNESS, "violation"), ("compilation failed", "incomplete")])
def test_native_failure_needs_the_registered_witness(ledger, tmp_path, line, expected):
    _, snapshot = ledger
    row = snapshot["evidence"][0]["checks"][2]
    row.update(status="failed", returncode=19)
    row["worker_result"].update(status="failed", returncode=19, stdout=line)
    assert report(ledger, tmp_path)["obligations"][2]["status"] == expected


def test_baseline_uses_same_grader_without_claiming_opt_in(ledger, tmp_path):
    scope, snapshot = ledger
    snapshot["events"][0]["payload"].clear()
    data = audit_scope.composition_report(scope, snapshot=snapshot, base=BASE, session_id="audit",
                                         repo=tmp_path, require_pinned_scope=False)
    assert data["selection"] == "baseline"
    assert [item["status"] for item in data["obligations"]] == ["pass"] * 3


def test_unrelated_maps_and_reworded_requirements_do_not_verify_scope(ledger, monkeypatch, tmp_path):
    _, snapshot = ledger
    unrelated = {"id": REQUIREMENTS[2]["id"], "statement": "Prints a version string",
                 "origin": "intended", "citations": [{"path": FILES[2]}]}
    fas = {"requirements": [unrelated], "surfaces": [
        {"path": path, "status": "mapped", "requirement_ids": [unrelated["id"]]} for path in FILES
    ]}
    snapshot["events"][1]["payload"]["requirements"] = {unrelated["id"]: specification_digest(unrelated)}
    monkeypatch.setattr(audit_scope.gitio, "read_file", lambda *_: canonical.json_bytes(fas))
    obligations = report(ledger, tmp_path)["obligations"]
    assert [item["status"] for item in obligations] == ["incomplete"] * 3
    assert {"unestablished_requirement": unrelated["id"]} in obligations[2]["gaps"]
