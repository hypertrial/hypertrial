import json
import subprocess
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


@pytest.mark.parametrize("source", [".mentat/fas.json", ".mentat/workspace.json", ".mentat/WORKSPACE.JSON"])
def test_mutable_audit_state_cannot_be_a_component_or_obligation_source(manifest, source):
    path, data = manifest
    data["components"][0]["paths"].append(source)
    data["obligations"][0]["source"] = source
    path.write_text(json.dumps(data))
    with pytest.raises(ValueError, match="component path is mutable Audit state"):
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
    checks = [check for item in result["obligations"] for check in item["checks"]]
    assert [(check["exitCode"], check["failedLine"]) for check in checks] == [(0, None)] * 3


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


@pytest.mark.parametrize(("line", "expected", "failed_line"),
                         [(WITNESS, "violation", WITNESS), ("compilation failed", "incomplete", None)])
def test_native_failure_needs_the_registered_witness(ledger, tmp_path, line, expected, failed_line):
    _, snapshot = ledger
    row = snapshot["evidence"][0]["checks"][2]
    row.update(status="failed", returncode=19)
    row["worker_result"].update(status="failed", returncode=19, stdout=line)
    obligation = report(ledger, tmp_path)["obligations"][2]
    assert obligation["status"] == expected
    assert obligation["checks"][0] == {"command": COMMANDS[2], "status": expected, "exitCode": 19,
                                       "failedLine": failed_line}


@pytest.mark.parametrize("decision", ["revise", "defer"])
def test_source_block_fences_checkpoint_for_revise_or_defer(ledger, tmp_path, decision):
    _, snapshot = ledger
    snapshot["decisions"] = [{"head": HEAD, "decision": decision, "source_batch_id": "source-review"}]
    assert report(ledger, tmp_path)["obligations"][2]["status"] == "incomplete"


def _fired_witness_with_source_unmapped_for_boundary(ledger, monkeypatch):
    """The boundary's witness fires, and its source is unmapped for its requirement: a carried mapping that is too narrow."""
    _, snapshot = ledger
    row = snapshot["evidence"][0]["checks"][2]
    row.update(status="failed", returncode=19)
    row["worker_result"].update(status="failed", returncode=19, stdout=WITNESS)
    fas = {"requirements": REQUIREMENTS, "surfaces": [
        {"path": FILES[0], "status": "mapped", "requirement_ids": [REQUIREMENTS[0]["id"]]},
        {"path": FILES[1], "status": "mapped", "requirement_ids": [REQUIREMENTS[1]["id"]]},
        {"path": FILES[2], "status": "mapped", "requirement_ids": [REQUIREMENTS[1]["id"]]},
    ]}
    monkeypatch.setattr(audit_scope.gitio, "read_file", lambda *_: canonical.json_bytes(fas))


def test_a_fired_witness_beside_only_an_unmapped_path_is_a_violation(ledger, tmp_path, monkeypatch):
    _fired_witness_with_source_unmapped_for_boundary(ledger, monkeypatch)
    obligation = report(ledger, tmp_path)["obligations"][2]
    assert obligation["gaps"] == [{"unmapped_paths": [FILES[2]]}]
    assert (obligation["status"], obligation["checks"][0]["status"]) == ("violation", "violation")


def test_a_fired_witness_beside_a_changed_contract_stays_incomplete(ledger, tmp_path, monkeypatch):
    _, snapshot = ledger
    row = snapshot["evidence"][0]["checks"][2]
    row.update(status="failed", returncode=19)
    row["worker_result"].update(status="failed", returncode=19, stdout=WITNESS)
    monkeypatch.setattr(audit_scope.gitio, "read_files",
                        lambda _repo, revision, paths: ((path, b"old" if revision == BASE else b"new") for path in paths))
    obligation = report(ledger, tmp_path)["obligations"][2]
    assert obligation["checks"][0]["status"] == "violation"
    assert {"unestablished_requirement": REQUIREMENTS[2]["id"]} in obligation["gaps"]  # the changed contract
    assert obligation["status"] == "incomplete"


def test_a_fired_witness_beside_another_gap_stays_incomplete(ledger, tmp_path, monkeypatch):
    _, snapshot = ledger
    _fired_witness_with_source_unmapped_for_boundary(ledger, monkeypatch)
    snapshot["evidence"][0]["checks"][0].update(status="failed", returncode=1)  # opt is not established
    snapshot["evidence"][0]["checks"][0]["worker_result"].update(status="failed", returncode=1)
    obligation = report(ledger, tmp_path)["obligations"][2]
    assert obligation["gaps"] == [{"unmapped_paths": [FILES[2]]}, {"unestablished_dependencies": ["opt"]}]
    assert obligation["checks"][0]["status"] == "violation" and obligation["status"] == "incomplete"


def test_a_check_for_another_head_has_no_exit_code_or_line(ledger, tmp_path):
    _, snapshot = ledger
    snapshot["evidence"] = [_record(OTHER_HEAD)]
    checks = [check for item in report(ledger, tmp_path)["obligations"] for check in item["checks"]]
    assert [(check["status"], check["exitCode"], check["failedLine"]) for check in checks] == [("incomplete", None, None)] * 3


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


def test_registered_notes_destination_must_be_separate_from_contract(manifest):
    path, data = manifest
    notes = "openspec/specs/composition-pilot/spec.md"
    data["components"][1]["paths"].append(notes)
    data["obligations"][0]["source"] = notes
    data["notes_path"] = notes
    path.write_text(json.dumps(data))
    with pytest.raises(ValueError, match="(?i)(source|contract|notes)"):
        audit_scope.load_scope(path, source=SOURCE, paths=[*FILES, notes], commands=COMMANDS)


@pytest.mark.parametrize("source", ["openspec/specs/composition-pilot/spec.md",
                                    "openspec/specs/composition-pilot",
                                    "openspec/specs/composition-pilot/spec.md/contract.md"])
def test_notes_destination_cannot_overlap_approved_source(manifest, source):
    path, data = manifest
    data["components"][1]["paths"].append(source)
    data["obligations"][0]["source"] = source
    data["notes_path"] = "openspec/specs/COMPOSITION-PILOT/spec.md"
    path.write_text(json.dumps(data))
    with pytest.raises(ValueError, match="(?i)(source|contract|notes)"):
        audit_scope.load_scope(path, source=SOURCE, paths=[*FILES, source], commands=COMMANDS)


def test_registered_selection_must_match_the_reviewed_session(ledger, tmp_path):
    scope, snapshot = ledger
    snapshot["events"][0]["payload"]["audit_selection"] = "whole-repo"
    whole = audit_scope.composition_report(scope, snapshot=snapshot, base=BASE, session_id="audit",
                                           repo=tmp_path, registered_selection="whole-repo")
    scoped = audit_scope.composition_report(scope, snapshot=snapshot, base=BASE, session_id="audit",
                                            repo=tmp_path, registered_selection="scoped")
    assert whole["selection"] == "whole-repo"
    assert [item["status"] for item in whole["obligations"]] == ["pass"] * 3
    assert [item["status"] for item in scoped["obligations"]] == ["incomplete"] * 3
    assert [item["status"] for item in report(ledger, tmp_path)["obligations"]] == ["incomplete"] * 3


def test_notes_manifest_cannot_use_unregistered_baseline(ledger, tmp_path):
    from dataclasses import replace

    scope, snapshot = ledger
    snapshot["events"][0]["payload"].clear()
    updated = replace(scope, notes_path="openspec/specs/pilot/spec.md")
    data = audit_scope.composition_report(updated, snapshot=snapshot, base=BASE, repo=tmp_path,
                                         session_id="audit", require_pinned_scope=False)
    assert all(item["status"] == "incomplete" for item in data["obligations"])


@pytest.mark.parametrize("notes", ["../spec.md", "docs/notes.md", "openspec/specs/../spec.md"])
def test_registered_notes_destination_must_be_a_safe_openspec_path(manifest, notes):
    manifest[1]["notes_path"] = notes
    with pytest.raises(ValueError):
        load(manifest)


@pytest.mark.parametrize("change", ["notes", "contract", "violation", "missing"])
def test_contract_integrity_and_expression_controls_on_git_checkpoints(tmp_path, change):
    """Use real committed blobs so notes and contract edits take distinct paths."""
    repo = tmp_path / "repo"
    repo.mkdir()

    def git(*args):
        return subprocess.check_output(["git", "-C", str(repo), *args], text=True).strip()

    git("init", "-q")
    git("config", "user.name", "Test")
    git("config", "user.email", "test@example.com")
    notes = "openspec/specs/composition-pilot/spec.md"
    for path, content in [(FILES[0], "optimizer\n"), (FILES[1], "evaluator\n"),
                          (FILES[2], "Approved expression rules\n"), (notes, "Reviewed notes\n")]:
        target = repo / path
        target.parent.mkdir(parents=True, exist_ok=True)
        target.write_text(content)
    requirements = [dict(item, spec_path=notes) for item in REQUIREMENTS]
    fas = {"requirements": requirements, "surfaces": [
        {"path": FILES[0], "status": "mapped", "requirement_ids": [requirements[0]["id"]]},
        {"path": FILES[1], "status": "mapped", "requirement_ids": [requirements[1]["id"]]},
        {"path": FILES[2], "status": "mapped", "requirement_ids": [requirements[1]["id"], requirements[2]["id"]]},
    ]}
    (repo / ".mentat").mkdir()
    (repo / ".mentat/fas.json").write_text(json.dumps(fas))
    git("add", ".")
    git("commit", "-qm", "approved contract")
    base = git("rev-parse", "HEAD")
    scope_path = tmp_path / "scope.json"
    data = {
        "version": 1, "source_revision": base, "notes_path": notes,
        "components": [{"id": "optimizer", "paths": [FILES[0]]},
                       {"id": "evaluator", "paths": [FILES[1], FILES[2]]}],
        "obligations": [
            {"id": name, "source": FILES[2], "components": owners, "requirement_id": item["id"],
             "statement": item["statement"], "depends_on": deps, "assumptions": [], "checks": [command],
             **({"witness": {"command": command, "exit_code": 19, "stdout_line": WITNESS}}
                if name == "boundary" else {})}
            for name, owners, deps, command, item in zip(
                ["opt", "eval", "boundary"], [["optimizer"], ["evaluator"], ["optimizer", "evaluator"]],
                [[], [], ["opt", "eval"]], COMMANDS, requirements, strict=True)
        ],
    }
    scope_path.write_text(json.dumps(data))
    scope = audit_scope.load_scope(scope_path, source=base, paths=[*FILES, notes], commands=COMMANDS)

    (repo / notes).write_text("Reviewed notes\nNew generated observations\n")
    if change == "contract":
        (repo / FILES[2]).write_bytes(b"Approved expression rules\nChanged\n")
    git("add", ".")
    git("commit", "-qm", "candidate observations")
    head = git("rev-parse", "HEAD")
    checks = [{"command": command, "base": base, "head": head, "status": "passed", "returncode": 0,
               "worker_result": {"revision": head, "status": "succeeded", "returncode": 0,
                                 "tools": {"rust": "pinned"}}} for command in COMMANDS]
    if change == "violation":
        checks[2].update(status="failed", returncode=19)
        checks[2]["worker_result"].update(status="failed", returncode=19, stdout=WITNESS)
    if change == "missing":
        checks[2]["worker_result"] = {}
    snapshot = {
        "session": {"id": "audit", "base": base, "status": "blocked"},
        "events": [{"kind": "session_started", "payload": {"audit_scope_digest": scope.digest,
                                                            "audit_plan_digest": scope.plan_digest}},
                   {"kind": "fas_reviewed", "payload": {"head": head, "decision_ids": ["a", "b"],
                                                        "requirements": {item["id"]: specification_digest(item)
                                                                         for item in requirements}}}],
        "evidence": [{"id": "worker-evidence", "method": "local-audit-configured-checks", "base": base,
                      "head": head, "checks": checks}],
    }
    result = audit_scope.composition_report(scope, snapshot=snapshot, base=base, session_id="audit", repo=repo)
    expected = {"notes": ["pass", "pass", "pass"], "contract": ["incomplete"] * 3,
                "violation": ["pass", "pass", "violation"], "missing": ["pass", "pass", "incomplete"]}
    assert [item["status"] for item in result["obligations"]] == expected[change]
