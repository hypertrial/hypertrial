"""Reproduce a deferred verification finding without authorizing an application change."""

import hashlib
import json
from typing import Any

from . import autonomy_audit_runtime as native
from . import gitio
from .autonomy_config import validate_source_checks
from .autonomy_review_composition import inventory
from .autonomy_runtime import git, git_paths
from .autonomy_spec_scope import INTENT_QUESTION_INSTRUCTION, digest
from .autonomy_state import ordinary_review_pair, record_digest
from .canonical import decode_json
from .project import safe_relative_path

PREPARE = "generate_audit_reproduction"
REVIEW = "review_audit_reproduction"
REPRODUCE = "reproduce_audit_defect"
CONFIRM = "review_audit_defect"
JOBS = frozenset({PREPARE, REVIEW, REPRODUCE, CONFIRM})
ESTABLISHED = {"observed", "intended"}
FAS_PATH = ".mentat/fas.json"

NOMINATION = (
    " For a specific suspected application defect, defer and include a defects entry naming its reviewed "
    "requirement, source location and concrete case or witness. If relevant include a verification request "
    "as a hint for preparing a separate isolated test. The request itself is never executed."
)
AUTHOR_SOURCE_CONTRACT = (
    '\nAuthor a reviewed source obligation when the included source supports it. Link the claim to an '
    'established requirement and cite the exact included file and observed revision. Use an optional '
    'formal_contract object shaped like this example: '
    '{"path":"module.py","function":"name","inputs":{"value":"int"},'
    '"requires":"value >= 0","ensures":"result >= 0"}. Use the actual path and function name. '
    'Cover every parameter by its exact name and type (int or bool). Choose an undecorated top-level pure Python '
    'function with ordinary parameters, no defaults, and an explicit same-type return on every branch. '
    'Use conditionals, simple local assignment without rebinding, comparisons, Boolean logic, integer '
    'addition or subtraction, and printable ASCII string literals without backslashes. Calls, loops, '
    'and mutable state are outside this verifier. Match requires to the requirement domain and make ensures a substantive postcondition '
    'over the inputs and result. Use result only in ensures. This obligation is scoped to the selected function. '
    'Record unsupported or unattempted coverage explicitly. Do not defer solely because another claim '
    'cannot be encoded, and never invent a contract or assert proof status.\n'
)
REVIEW_SOURCE_CONTRACT = (
    '\nReview each formal_contract against the exact included source and linked requirement. Check the '
    'selected function, parameter types, input domain, assumptions and postcondition. Require a satisfiable '
    'domain and check that the assumptions and postcondition preserve the requirement. Keep conclusions scoped '
    'to the selected function. Module binding, callers and application behavior need their own evidence. '
    'Flag fabricated or unsupported obligations and accept explicit gaps when the rest is defensible. '
    'The controller runs the proof after specification acceptance and derives its status.\n'
)


def configured_checks_enabled(controller: Any, payload: dict) -> bool:
    trial = controller.local_trial
    return (trial is not None and not trial["repair_paths"] and controller.spec_surface is None
            and not payload.get("repair"))


def enabled(controller: Any, payload: dict) -> bool:
    return configured_checks_enabled(controller, payload) and not payload.get("source_cycle_id")


def checks_admitted(controller: Any, payload: dict, head: str) -> bool:
    """Whether an early stop by this job may queue configured checks on this checkpoint head: only a job without a
    source cycle, on a head no source correction fenced."""
    return (configured_checks_enabled(controller, payload) and not payload.get("source_cycle_id")
            and not controller.store.source_head_fenced(controller.session_id, head))


def latest_checkpoint(snapshot: dict) -> dict | None:
    for event in reversed(snapshot["events"]):
        if event["kind"] == "fas_reviewed":
            return event["payload"]
    return None


def _requirements(controller: Any, checkpoint: dict) -> dict[str, dict]:
    fas = json.loads(gitio.read_file(controller.repo, checkpoint["head"], FAS_PATH))
    requirements = {entry["id"]: entry for entry in fas["requirements"]}
    if {rid: digest(entry) for rid, entry in requirements.items()} != checkpoint["requirements"]:
        raise ValueError("Audit reviewed requirements do not match the checkpoint")
    return requirements


def _hints(pair: list[dict], requirements: dict) -> list[dict]:
    hints = []
    for reviewer in sorted(pair, key=lambda entry: entry["item_id"]):
        result = reviewer["outcome"]["result"]
        if result["decision"] != "defer":
            continue
        for defect in result.get("defects", []):
            rid, summary = defect.get("requirement_id"), defect.get("summary")
            if rid in requirements and isinstance(summary, str) and summary.strip():
                hint = {
                    "requirement_id": rid,
                    "summary": summary[:2000],
                    "location": defect.get("location", "")[:512],
                    "native_requested": bool(result.get("verification_requests")),
                }
                if hint not in hints:
                    hints.append(hint)
                break
    return hints


def nominate(controller: Any, job: dict, pair: list[dict]) -> None:
    """Start one evidence attempt for this authenticated verification cohort."""
    payload = job["payload"]
    if payload["kind"] != "review_verification" or not enabled(controller, payload):
        return
    _start(controller, payload["target_head"], payload["review_cohort"], pair,
           [reviewer["decision"]["reviewer_id"] for reviewer in pair])


def nominate_generated(controller: Any, job: dict, outcome: dict) -> None:
    """A deferring verification generator nominates its own defect; its job id is the cohort."""
    payload = job["payload"]
    if payload["kind"] != "generate_verification" or not enabled(controller, payload):
        return
    snapshot = controller.store.snapshot(controller.session_id)
    if any(j["item_id"] == "audit.prepare." + job["id"] for j in snapshot["jobs"]):
        return  # one nomination per generator job, also when its transition is replayed
    checkpoint = latest_checkpoint(snapshot)
    # A retry round generates from its own proposal, so the checkpoint must be an ancestor, not the target.
    if checkpoint is None or git(controller.repo, "merge-base", checkpoint["head"], outcome["head"]) != checkpoint["head"]:
        return
    if controller.store.source_head_fenced(controller.session_id, snapshot["session"]["head"]):
        return  # enqueueing the reproduction on a fenced session head would be refused
    _start(controller, outcome["head"], job["id"], [{"id": job["id"], "item_id": job["item_id"], "outcome": outcome}],
           [outcome["author_id"]])


def _start(controller: Any, head: str, cohort: str, nominators: list[dict], prior_authors: list[str]) -> None:
    snapshot = controller.store.snapshot(controller.session_id)
    checkpoint = latest_checkpoint(snapshot)
    if checkpoint is None or controller.store.source_head_fenced(controller.session_id, head):
        return
    requirements = _requirements(controller, checkpoint)
    hints = _hints(nominators, requirements)
    if not hints:
        return
    direct = {hint["requirement_id"] for hint in hints}
    eligible = sorted(
        (r for r in requirements.values() if r["origin"] in ESTABLISHED),
        key=lambda r: (r["id"] not in direct, r["area"] not in {"product", "functional"}, r["id"]),
    )[:24]
    if not eligible:
        return
    scope = {
        "base": snapshot["session"]["base"],
        "head": snapshot["session"]["head"],
        "checkpoint": checkpoint["head"],
        "cohort": cohort,
        "nominators": sorted(entry["id"] for entry in nominators),
        "eligible": {r["id"]: record_digest(r) for r in eligible},
    }
    controller._enqueue("ivl", "implementer", "audit.prepare." + scope["cohort"], {
        "kind": PREPARE, "target_head": scope["head"], "audit_scope": scope,
        "approved_requirements": [
            {"id": r["id"], "origin": r["origin"], "statement": r["statement"][:1600],
             "citations": r.get("citations", [])[:4]} for r in eligible
        ],
        "feedback": hints,
        "prior_authors": prior_authors,
    })


def _nominators(controller: Any, snapshot: dict, scope: dict) -> tuple[list[dict], str]:
    """Re-derive the nominating entries and their proposal head: a reviewer pair, or one deferring generator."""
    jobs = [j for j in snapshot["jobs"] if j["id"] in scope["nominators"]]
    if len(jobs) == 1 and jobs[0]["payload"]["kind"] == "generate_verification":
        job = jobs[0]
        if (scope["nominators"] != [job["id"]] or scope["cohort"] != job["id"] or job["status"] != "succeeded"
                or job["outcome"]["head"] != job["payload"]["target_head"] or not enabled(controller, job["payload"])
                or controller.store.transition_status(job["id"]) == "stale"):
            raise ValueError("Audit verification nomination changed")
        return [{"id": job["id"], "item_id": job["item_id"], "outcome": job["outcome"]}], job["outcome"]["head"]
    if len(jobs) != 2 or not all(enabled(controller, j["payload"]) for j in jobs):
        raise ValueError("Audit verification reviewers unavailable")
    proposal = jobs[0]["payload"]["proposal"]
    pair = ordinary_review_pair(controller, "review_verification", scope["cohort"], proposal)
    if not pair or sorted(j["id"] for j in pair) != scope["nominators"]:
        raise ValueError("Audit verification nomination changed")
    return pair, proposal["head"]


def _scope(controller: Any, scope: dict) -> dict[str, dict]:
    snapshot = controller.store.snapshot(controller.session_id)
    session = snapshot["session"]
    checkpoint = latest_checkpoint(snapshot)
    if (
        not enabled(controller, {})
        or session["base"] != scope["base"]
        or session["head"] != scope["head"]
        or checkpoint is None or checkpoint["head"] != scope["checkpoint"]
        or controller.store.source_head_fenced(controller.session_id, scope["head"])
        or controller.store.source_head_fenced(controller.session_id, scope["checkpoint"])
    ):
        raise ValueError("Audit reproduction scope is stale or no longer authorized")
    requirements = _requirements(controller, checkpoint)
    nominators, head = _nominators(controller, snapshot, scope)
    if (
        not _hints(nominators, requirements)
        or controller.store.source_head_fenced(controller.session_id, head)
        or git(controller.repo, "merge-base", scope["checkpoint"], head) != scope["checkpoint"]
    ):
        raise ValueError("Audit verification nomination changed")
    current = {r["id"]: r for r in snapshot["requirements"]}
    for rid, identity in scope["eligible"].items():
        r = requirements.get(rid)
        if r is None or r["origin"] not in ESTABLISHED or record_digest(r) != identity or current.get(rid) != r:
            raise ValueError("Audit reproduction requirement changed")
    return requirements


def preparation(result: dict, scope: dict) -> dict:
    """Parse only the version-independent, bounded preparation descriptor."""
    replay = decode_json(result["summary"].encode(), limit=8192)
    if not isinstance(replay, dict) or replay.get("requirement_id") not in scope["eligible"]:
        raise ValueError("Audit reproduction needs an accepted established requirement")
    if replay.get("kind") == "native" and set(replay) == {"kind", "requirement_id", "framework", "case"}:
        if not native.valid_case(replay["framework"], replay["case"]):
            raise ValueError("Audit native test case is unsupported")
        changes = result.get("changes", [])
        if (
            len(changes) != 1 or changes[0].get("path") != native.TEST_PATH
            or changes[0].get("operation") != "write" or not changes[0].get("content", "").strip()
            or len(changes[0]["content"].encode()) > 32768
        ):
            raise ValueError("Audit reproduction requires one bounded native test file")
    elif replay.get("kind") == "source" and set(replay) == {"kind", "requirement_id", "contract"}:
        contract = replay["contract"]
        if (
            not isinstance(contract, dict)
            or set(contract) != {"path", "function", "inputs", "requires", "ensures"}
            or result.get("changes")
        ):
            raise ValueError("Audit source reproduction requires a contract and no file changes")
        validate_source_checks([contract])
    else:
        raise ValueError("unsupported Audit reproduction descriptor")
    return replay


def _artifact(repo, snapshot: str, head: str, replay: dict) -> dict:
    if replay["kind"] == "source":
        if head != snapshot:
            raise ValueError("Audit source reproduction changed the original revision")
        path = replay["contract"]["path"]
        return {"source_sha256": hashlib.sha256(gitio.read_file(repo, snapshot, path)).hexdigest()}
    changed = git_paths(repo, "diff", "--name-only", "-z", "--no-renames", snapshot, head)
    added = git_paths(repo, "diff", "--name-only", "-z", "--no-renames", "--diff-filter=A", snapshot, head)
    if changed != [native.TEST_PATH] or added != changed:
        raise ValueError("Audit worker revision differs by more than the test file")
    if git(repo, "rev-list", "--parents", "-n", "1", head).split() != [head, snapshot]:
        raise ValueError("Audit test was not prepared directly on the snapshot")
    mode, _, content = gitio.read_file_entry(repo, head, native.TEST_PATH)
    if mode != "100644" or not content or len(content) > 32768:
        raise ValueError("invalid Audit native test artifact")
    return {"artifact_sha256": hashlib.sha256(content).hexdigest()}


def _gap(controller: Any, job: dict, summary: str) -> None:
    controller.store.put_record(controller.session_id, "finding", {"origin": "controller",
        "id": record_digest({"audit": job["id"]}), "loop": "ivl", "status": "inconclusive",
        "summary": summary,
    })


def _approval(controller: Any, proposal: dict, cohort: str) -> list[dict]:
    pair = ordinary_review_pair(controller, REVIEW, cohort, proposal)
    if not pair or any(r["decision"]["decision"] != "accept" for r in pair):
        raise ValueError("Audit reproduction lacks two current independent approvals")
    return pair


def _review_feedback(pair: list[dict]) -> list[dict]:
    return [
        {"decision": r["decision"]["decision"], "summary": r["decision"]["summary"][:2000]}
        for r in sorted(pair, key=lambda entry: entry["item_id"])
    ]


def _revision(controller: Any, revision: dict, scope: dict) -> list[dict]:
    original = revision["proposal"]
    if original.get("round", 0) != 0 or original.get("audit_revision"):
        raise ValueError("Audit reproduction correction is already exhausted")
    original_scope, _ = _proposal(controller, original)
    pair = ordinary_review_pair(controller, REVIEW, revision["cohort"], original)
    if not pair or any(r["decision"]["decision"] not in {"accept", "revise"} for r in pair) or not any(
        r["decision"]["decision"] == "revise" for r in pair
    ):
        raise ValueError("Audit correction lacks an authenticated revision request")
    rid = original["audit_replay"]["requirement_id"]
    expected_scope = {**original_scope, "eligible": {rid: original_scope["eligible"][rid]}}
    if scope != expected_scope or revision.get("rejected_replay") != original["audit_replay"]:
        raise ValueError("Audit correction inputs changed")
    return pair


def _proposal(controller: Any, proposal: dict) -> tuple[dict, dict]:
    scope = proposal["audit_scope"]
    requirements = _scope(controller, scope)
    replay = proposal["audit_replay"]
    revision = proposal.get("audit_revision")
    if revision is not None:
        old = revision["proposal"]
        pair = _revision(controller, revision, scope)
        excluded = {old["author_id"], *old["prior_authors"],
                    *(r["decision"]["reviewer_id"] for r in pair)}
        if (proposal.get("round") != 1 or proposal.get("root_item") != old["root_item"]
                or not excluded <= set(proposal.get("prior_authors", []))):
            raise ValueError("Audit correction round, root or reviewer exclusions changed")
        if (replay["kind"] == old["audit_replay"]["kind"]
                and (replay == old["audit_replay"] if replay["kind"] == "source"
                     else proposal["audit_artifact"] == old["audit_artifact"])):
            raise ValueError("Audit correction reused the rejected reproduction")
    elif proposal.get("round", 0) != 0:
        raise ValueError("Audit reproduction round lacks a revision request")
    if (
        proposal["parent"] != scope["head"]
        or proposal["audit_artifact"] != _artifact(controller.repo, scope["head"], proposal["head"], replay)
        or replay["requirement_id"] not in scope["eligible"]
        or proposal["audit_requirement"] != requirements[replay["requirement_id"]]
    ):
        raise ValueError("Audit replay artifact or requirement changed")
    return scope, requirements[replay["requirement_id"]]


def authenticate(controller: Any, job: dict) -> None:
    payload = job["payload"]
    kind = payload["kind"]
    if kind == PREPARE:
        scope = payload["audit_scope"]
        _scope(controller, scope)
        revision = payload.get("audit_revision")
        if revision is not None:
            pair = _revision(controller, revision, scope)
            original = revision["proposal"]
            excluded = {original["author_id"], *original["prior_authors"],
                        *(r["decision"]["reviewer_id"] for r in pair)}
            requirement = _scope(controller, scope)[original["audit_replay"]["requirement_id"]]
            approved = [{"id": requirement["id"], "origin": requirement["origin"],
                         "statement": requirement["statement"][:1600],
                         "citations": requirement.get("citations", [])[:4]}]
            if (payload.get("round") != 1 or job["item_id"] != original["root_item"]
                    or not excluded <= set(payload.get("prior_authors", []))
                    or payload.get("feedback") != _review_feedback(pair)
                    or payload.get("approved_requirements") != approved):
                raise ValueError("Audit correction inputs, identities or round changed")
        elif payload.get("round", 0) != 0:
            raise ValueError("Audit correction lacks its revision request")
        if payload["target_head"] != scope["head"]:
            raise ValueError("Audit preparation is not pinned to the original snapshot")
        return
    proposal = payload["proposal"]
    _, requirement = _proposal(controller, proposal)
    if payload["target_head"] != proposal["head"]:
        raise ValueError("Audit job target does not match the reviewed artifact")
    if kind in {REPRODUCE, CONFIRM}:
        _approval(controller, proposal, payload["audit_approval"])
    if kind == CONFIRM:
        evidence = payload["evidence"]
        current = next((e for e in controller.store.snapshot(controller.session_id)["evidence"]
                        if e["id"] == evidence["id"]), None)
        if (
            current is None or current != evidence or current.get("freshness") == "stale"
            or evidence["status"] != "violation"
            or payload["requirement"] != requirement
        ):
            raise ValueError("Audit confirmation lacks current reproduction evidence")


def prompt(kind: str) -> str:
    if kind == PREPARE:
        return (
            " Prepare one reproduction for the included verification finding, with the original application "
            "untouched. When audit_revision is provided, correct the rejected reproduction using both review "
            "summaries and the supplied rejected test or source contract, and stay within the same requirement. "
            "Select an approved requirement whose documented meaning entails the expected result; "
            "an inferred arithmetic restatement is not authority. If a native test was requested, prefer it. "
            f"For native reproduction, write exactly one file at {native.TEST_PATH} with operation write. "
            "It must define one unparameterized named unittest or pytest case exercising the real application. "
            "No setup changes, runner commands, fixtures requiring plugins, or synthetic failures. Assert the "
            "expected result explicitly in the named test function or method. Set summary to a JSON string "
            'with exactly {"kind":"native","framework":"unittest" or "pytest","case":"Class.test_method for '
            'unittest or test_func / Class::test_method for pytest","requirement_id":"approved ID"}. '
            "For a supported pure Python source contract, propose no file changes and use a JSON summary "
            'with exactly {"kind":"source","requirement_id":"approved ID","contract":{"path":"...","function":"...",'
            '"inputs":{"arg":"int or bool"},"requires":"...","ensures":"..."}}. '
            "Accept only to submit the artifact for independent review, or defer with an explicit gap. "
            "Do not request executable commands."
            + INTENT_QUESTION_INSTRUCTION
        )
    if kind == REVIEW:
        return (
            " Independently review the bound audit case and exact artifact against the documented requirement "
            "and application. Accept only if the case is in the documented domain and a failed assertion or "
            "counterexample would demonstrate the claimed violation. For a test file, verify that it exercises "
            "the real implementation, would pass on conforming behavior, identifies one assertion in the named "
            "test, and has no unrelated effects. Revise for a correctable defect in the test or contract and "
            "name the needed correction in summary; "
            "defer when an owner decision is needed or the issue cannot be corrected. Do not edit or request execution."
            + INTENT_QUESTION_INSTRUCTION
        )
    return (
        " Independently adjudicate the exact recorded worker evidence against the accepted documented "
        "requirement and original application. Inspect the complete relevant source and, for a native case, "
        "its reviewed artifact and the named assertion. A native test and the application share an interpreter. "
        "Treat its output as an observation. Verify the mismatch from the pinned application and approved test "
        "as well; defer on possible interference, missing application context, or ambiguous results. "
        "The documented queue or API rule can entail a "
        "numeric case without treating an inferred requirement as established. Accept only for a proven "
        "case within the documented input domain. On acceptance include one defects item with matching "
        "requirement_id and evidence_id, source location as path:line, and a summary stating the expected "
        "and observed behavior. Otherwise defer. Do not propose code changes or commands."
    )


def execute(controller: Any, job: dict, deadline: float) -> dict:
    payload = job["payload"]
    proposal = payload["proposal"]
    scope = proposal["audit_scope"]
    replay, artifact = proposal["audit_replay"], proposal["audit_artifact"]
    remaining = deadline - controller.clock()
    if remaining <= 0 or controller.stop.is_set():
        return {"status": "failed", "error": "session ended"}
    source = None
    result: dict[str, Any]
    if replay["kind"] == "native":
        result = native.run_native_case(
            controller.worker, controller.repo, proposal["head"], framework=replay["framework"],
            case=replay["case"], artifact_sha256=artifact["artifact_sha256"],
            timeout_seconds=min(600, max(1, int(remaining))),
        )
        status = {"assertion-failed": "violation", "passed": "not-reproduced"}.get(result["status"], "incomplete")
    else:
        from .source_verify import verify_source

        source = verify_source(controller.repo, scope["head"], **replay["contract"],
                               timeout_ms=min(5000, max(1, int(remaining * 1000))))
        result = {"status": "incomplete", "reason": "Audit source counterexample unavailable"}
        status = "incomplete"
        reproduce = getattr(controller.worker, "reproduce", None)
        if source["status"] == "proved":
            status = "not-reproduced"
            result = source
        elif source["status"] == "counterexample" and callable(reproduce):
            remaining = deadline - controller.clock()
            if remaining <= 0 or controller.stop.is_set():
                return {"status": "failed", "error": "session ended"}
            source = {**source, "id": record_digest({"audit-source": job["id"]}),
                      "requirement_id": replay["requirement_id"]}
            witness = source["counterexample"]
            replay_result = reproduce(
                controller.repo, scope["head"], source, timeout_seconds=min(600, max(1, int(remaining))),
            )
            if isinstance(replay_result, dict):
                result = replay_result
            inputs = result.get("inputs")
            if (
                result.get("status") == "passed" and result.get("revision") == scope["head"]
                and result.get("source_sha256") == artifact["source_sha256"]
                and result.get("evidence_id") == source["id"]
                and result.get("method") == "protected-runtime-reproduction"
                and isinstance(inputs, dict) and record_digest(inputs) == record_digest(witness)
                and result.get("precondition") is True and result.get("postcondition") is False
                and result.get("violated") is True and result.get("tools")
            ):
                status = "violation"
    if controller.stop.is_set() or controller.clock() >= deadline:
        return {"status": "failed", "error": "session ended"}
    return {"status": "succeeded", "evidence": {
        "status": status, "method": "local-audit-reproduction", "base": scope["base"],
        "head": scope["head"], "worker_head": proposal["head"], "checkpoint": scope["checkpoint"],
        "requirement_id": replay["requirement_id"], "artifact": artifact,
        "review_cohort": payload["audit_approval"], "reproduction": result, "source": source,
        **({"scope": "Native case observation; the application and test share the worker interpreter."}
           if replay["kind"] == "native" else {}),
    }}


def _source_location(repo, head: str, value: str) -> bool:
    path, separator, line = value.rpartition(":")
    if not separator or not line.isascii() or not line.isdecimal() or len(line) > 9:
        return False
    try:
        raw = gitio.read_file(repo, head, safe_relative_path(path))
    except (OSError, ValueError):
        return False
    return 1 <= int(line) <= len(raw.splitlines())


def advance(controller: Any, job: dict, outcome: dict) -> None:
    payload = job["payload"]
    kind = payload["kind"]
    authenticate(controller, job)
    if kind == PREPARE:
        # shortcut: author id is a per-call backend id, so this catches only a reused id; upgrade with a stable author identity
        if outcome["author_id"] in payload.get("prior_authors", []):
            _gap(controller, job, "Audit reproduction was prepared by a prior author")
            return
        if outcome["result"]["decision"] != "accept":
            _gap(controller, job, "Audit reproduction preparation deferred")
            return
        scope = payload["audit_scope"]
        replay = outcome["audit_replay"]
        artifact = _artifact(controller.repo, scope["head"], outcome["head"], replay)
        requirement = _scope(controller, scope)[replay["requirement_id"]]
        proposal = {
            "head": outcome["head"], "parent": outcome["parent"],
            "author_id": outcome["author_id"], "diff_digest": outcome["diff_digest"],
            "root_item": job["item_id"], "audit_scope": scope,
            "audit_replay": replay, "audit_artifact": artifact, "audit_requirement": requirement,
            "round": payload.get("round", 0), "prior_authors": payload.get("prior_authors", []),
            **({"audit_revision": payload["audit_revision"]} if "audit_revision" in payload else {}),
        }
        _proposal(controller, proposal)
        controller._enqueue_reviewers(job, proposal, REVIEW)
        return
    proposal = payload["proposal"]
    scope, requirement = _proposal(controller, proposal)
    if kind == REVIEW:
        result = outcome["result"]
        controller.store.put_record(controller.session_id, "decision", {
            "id": record_digest({"audit-review": job["id"]}), "job_id": job["id"],
            "author_id": proposal["author_id"], "reviewer_id": outcome["author_id"],
            "decision": result["decision"], "status": "passed" if result["decision"] == "accept" else "incomplete",
            "summary": result["summary"], "head": outcome["head"], "base": scope["base"],
            "diff_digest": outcome["diff_digest"], "review_kind": REVIEW,
            "review_cohort": payload["review_cohort"], "check_evidence_id": None, "check_key": None,
        })
        pair = ordinary_review_pair(controller, REVIEW, payload["review_cohort"], proposal)
        if not pair:
            return
        if any(r["decision"]["decision"] != "accept" for r in pair):
            decisions = [r["decision"]["decision"] for r in pair]
            if (proposal.get("round", 0) == 0 and "revise" in decisions
                    and all(d in {"accept", "revise"} for d in decisions)):
                rid = proposal["audit_replay"]["requirement_id"]
                revised_scope = {**scope, "eligible": {rid: scope["eligible"][rid]}}
                revision = {
                    "proposal": proposal, "cohort": payload["review_cohort"],
                    "rejected_replay": proposal["audit_replay"],
                }
                controller._enqueue("ivl", "implementer", proposal["root_item"], {
                    "kind": PREPARE, "target_head": scope["head"], "audit_scope": revised_scope,
                    "round": 1, "audit_revision": revision,
                    "approved_requirements": [{"id": requirement["id"], "origin": requirement["origin"],
                                               "statement": requirement["statement"][:1600],
                                               "citations": requirement.get("citations", [])[:4]}],
                    "feedback": _review_feedback(pair),
                    "prior_authors": list(dict.fromkeys([*proposal["prior_authors"], proposal["author_id"],
                        *(r["decision"]["reviewer_id"] for r in pair)])),
                })
            else:
                _gap(controller, job, "Independent reviewers did not approve the Audit reproduction")
            return
        controller._enqueue("ivl", "verifier", "audit.run." + scope["cohort"], {
            "kind": REPRODUCE, "target_head": proposal["head"], "proposal": proposal,
            "audit_approval": payload["review_cohort"],
        })
        return
    if kind == REPRODUCE:
        evidence = {"id": record_digest({"audit-run": job["id"]}), "job_id": job["id"], **outcome["evidence"]}
        controller.store.put_record(controller.session_id, "evidence", evidence)
        if evidence["status"] != "violation":
            if evidence["status"] == "incomplete":
                _gap(controller, job, "Audit reproduction did not produce usable worker evidence")
            elif proposal["audit_replay"]["kind"] == "native":
                _gap(controller, job, "The native case reported a pass; the suspected defect remains unresolved")
            controller._event("audit_reproduction_finished", {"evidence_id": evidence["id"], "status": evidence["status"]})
            return
        controller._enqueue("ivl", "code-reviewer", "audit.confirm." + scope["cohort"], {
            **payload, "kind": CONFIRM, "evidence": evidence, "requirement": requirement,
        })
        return
    evidence = payload["evidence"]
    result = outcome["result"]
    excluded = {proposal["author_id"], *proposal["prior_authors"]}
    excluded.update(r["decision"]["reviewer_id"] for r in _approval(controller, proposal, payload["audit_approval"]))
    defects = result.get("defects", [])
    if (
        result["decision"] != "accept" or outcome["author_id"] in excluded or len(defects) != 1
        or defects[0].get("requirement_id") != requirement["id"]
        or defects[0].get("evidence_id") != evidence["id"] or not defects[0]["summary"].strip()
        or defects[0].get("location", "").rpartition(":")[0] not in outcome["audit_sources"]
        or not _source_location(controller.repo, scope["head"], defects[0].get("location", ""))
    ):
        _gap(controller, job, "Independent adjudication did not confirm the Audit defect")
        return
    if not any(
        event["kind"] == "domain_adjudicated" and event["payload"]["defect"]["evidence_id"] == evidence["id"]
        for event in controller.store.snapshot(controller.session_id)["events"]
    ):
        controller._event("domain_adjudicated", {"reviewer_id": outcome["author_id"], "defect": defects[0]})


def stop_mapping(controller: Any, job: dict, reason: str) -> None:
    """End local Audit mapping early on the latest accepted checkpoint, once per checkpoint head."""
    assert controller.session_id
    if (not configured_checks_enabled(controller, job["payload"])
            or controller.store.specification_work_active(controller.session_id, job["id"])
            or controller.store.pending_feedback(controller.session_id, limit=1)):
        return  # unfinished specification work or owner feedback reaches its own end and stops mapping then
    snapshot = controller.store.snapshot(controller.session_id)
    checkpoint = latest_checkpoint(snapshot)
    if checkpoint is None:
        return
    head = checkpoint["head"]
    if not checks_admitted(controller, job["payload"], head):
        cycle = job["payload"].get("source_cycle_id")
        if cycle is None or controller.store.source_cycle_blocked(controller.session_id, cycle):  # an active cycle ends itself
            gap = digest({"head": head, "record": "mapping-refused"})
            if not any(finding["id"] == gap for finding in snapshot["findings"]):
                fenced_by = controller.store.source_head_fence_owner(controller.session_id, head)
                summary = (f"The latest accepted specification checkpoint {head} is fenced by the blocked source correction"
                           if cycle and fenced_by == cycle else
                           f"The latest accepted specification checkpoint {head} is not fenced by the blocked source correction"
                           if cycle else f"The latest accepted specification checkpoint {head} is fenced by an unresolved source correction")
                controller.store.put_record(controller.session_id, "finding", {"origin": "controller",
                    "id": gap, "status": "inconclusive", "loop": "scl",
                    "summary": summary + ", so no checks or verification were queued."})
        return
    if controller.store.verification_queued(controller.session_id, head):
        return  # the final path, or an earlier early stop, already verifies this checkpoint
    try:
        composed = controller._review_composition(head)["checkpoint"] == head
        error = ""
    except ValueError as exc:  # e.g. a sibling checkpoint that needs reconciliation
        composed, error = False, f" ({exc})"
    if not composed:
        controller.store.put_record(
            controller.session_id,
            "finding",
            {"origin": "controller",
                "id": digest({"head": head, "record": "mapping-unvalidated"}),
                "status": "inconclusive",
                "loop": "scl",
                "summary": f"The latest accepted specification checkpoint could not be validated{error}, "
                           "so no checks or verification were queued.",
            },
        )
        return
    if "authors" not in checkpoint:
        raise ValueError("accepted specification checkpoint lacks its review chain; cannot queue verification")
    fas = json.loads(gitio.read_file(controller.repo, head, FAS_PATH))
    mapped = {surface["path"] for surface in fas["surfaces"] if surface["status"] == "mapped"}
    unmapped = sum(1 for entry in inventory(controller.repo, head) if entry["path"] not in mapped)
    # Each stopping job gets its own items, so a stale verification is replaced; a restart re-finds the same items.
    controller._queue_verification(job, head, fas, checkpoint["authors"], suffix="." + job["id"])
    gap = digest({"head": head, "record": "mapping-stopped"})
    if not any(finding["id"] == gap for finding in snapshot["findings"]):  # the first stop's gap stands
        controller.store.put_record(
            controller.session_id,
            "finding",
            {"origin": "controller",
                "id": gap,
                "status": "inconclusive",
                "loop": "scl",
                "summary": f"Specification mapping ended early: {reason}. {unmapped} tracked paths are not mapped; "
                           + ("checks are queued" if job["payload"].get("source_cycle_id") else "checks and verification are queued")
                           + " on the latest accepted checkpoint.",
            },
        )
