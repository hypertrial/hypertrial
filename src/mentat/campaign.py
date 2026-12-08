"""Campaigns: the audits of one approved scope, Run Again admission, and the owner context that a Run Again carries.

A campaign is the set of audits whose receipts name the approval subject digest of a scope, so its campaignId is that
digest. Membership is read from the receipts and never stored. This module reads the journal and never writes it, and
the audit child never imports it: the parent writes the owner context into the audit's directory and the child reads it.
"""

from pathlib import Path

from . import audit_run, decisions, evidence, workspace

CAP = 3
ALL_PASS = "Every rule passes."
RUN_CAP = "Three runs reached."
TWO_CUTOFFS = "Two runs in a row stopped at the time limit."
ACTIVE_MESSAGE = "An audit is already active for this copy"


def _approval(entries: list[dict], wid: str) -> dict:
    """The newest scope.approval of the workspace. Its subject digest names the campaign."""
    entry = next((entry for entry in reversed(entries) if entry["kind"] == decisions.SCOPE_APPROVAL
                  and entry["subject"]["workspaceId"] == wid), None)
    if entry is None:
        raise workspace.WorkspaceError("not_found", "Campaign not found")
    return entry


def _members(state: Path, wid: str, campaign: str) -> list[dict]:
    """The campaign's audits in run order. A receipt without a campaignId is not a member."""
    found = [item for item in audit_run.list(state, wid) if item.get("campaignId") == campaign]
    return sorted(found, key=lambda item: (item["createdAt"], item["run"]))


def _completed(members: list[dict]) -> list[dict]:
    return [item for item in members if item["status"] == "completed"]


def _latest_decisions(entries: list[dict]) -> dict:
    """The latest rule.decision entry for each (auditId, obligationId)."""
    latest = {}
    for entry in entries:
        if entry["kind"] == decisions.RULE_DECISION:
            latest[(entry["subject"]["auditId"], entry["subject"]["obligationId"])] = entry
    return latest


def _rules(state: Path, aid: str, latest: dict) -> list[dict]:
    """Each rule of a completed run with its status and its latest decision, which is "none" when there is none."""
    rules = []
    for rule in audit_run.result(state, aid)["rules"]:
        entry = latest.get((aid, rule["obligationId"]))
        rules.append({"obligationId": rule["obligationId"], "status": rule["status"],
                      "decision": "none" if entry is None else entry["choice"]})
    return rules


def _stop(state: Path, completed: list[dict], latest: dict) -> dict | None:
    """The first stop rule that applies, checked in this order: all_pass, run_cap, two_cutoffs."""
    if not completed:
        return None
    if all(rule["status"] == "pass" for rule in _rules(state, completed[-1]["auditId"], latest)):
        return {"reason": "all_pass", "detail": ALL_PASS}
    if len(completed) >= CAP:
        return {"reason": "run_cap", "detail": RUN_CAP}
    if len(completed) >= 2 and all(item["exitCode"] == 3 for item in completed[-2:]):
        return {"reason": "two_cutoffs", "detail": TWO_CUTOFFS}
    return None


def _closed(state: Path, completed: list[dict], latest: dict) -> str | None:
    """Why Run Again from the latest completed run is refused by the campaign, or None. completed is not empty."""
    stop = _stop(state, completed, latest)
    if stop is not None:
        return f"Campaign finished: {stop['detail']}"
    last = completed[-1]
    if any(rule["decision"] == "none" for rule in _rules(state, last["auditId"], latest)):
        return f"Decide every rule of run {last['run']} before running again."
    return None


def admit(state: Path, wid: str, again_of: str | None) -> tuple[int, str]:
    """Admit one more audit of the workspace's approved scope and return (run, campaignId), or raise the refusal.

    again_of is None for a plain start, or the auditId of the run to run again from. Nothing is written.
    """
    entries = decisions.read(state)
    campaign = _approval(entries, wid)["subjectDigest"]
    members = _members(state, wid, campaign)
    completed = _completed(members)
    if again_of is not None:
        again = audit_run.get(state, again_of)
        if again["workspaceId"] != wid:
            raise workspace.WorkspaceError("invalid_request", "That audit belongs to another workspace")
        if again["approval"]["subjectDigest"] != campaign:
            raise workspace.WorkspaceError("conflict", "The scope changed after that run. Start a new audit.")
    if any(item["status"] in audit_run.ACTIVE for item in members):
        raise workspace.WorkspaceError("conflict", ACTIVE_MESSAGE)
    if again_of is None:
        if completed:
            raise workspace.WorkspaceError("conflict", "This scope already has results. Use Run Again.")
        return 1, campaign
    if not completed:
        raise workspace.WorkspaceError("conflict", "There is no completed run to run again from.")
    if completed[-1]["auditId"] != again_of:
        raise workspace.WorkspaceError(
            "conflict", f"Run Again starts from the latest completed run (run {completed[-1]['run']}).")
    closed = _closed(state, completed, _latest_decisions(entries))
    if closed is not None:
        raise workspace.WorkspaceError("conflict", closed)
    return len(completed) + 1, campaign


def owner_context(state: Path, campaign: str, again_of: str) -> dict:
    """The owner context for the run that runs again from again_of, without its auditId and run.

    suggestions are the Owner's latest suggest decisions on again_of's rules. answers are the latest answer to each
    question over the campaign's completed runs. carried is the newest member's reviewed FAS, or None.
    """
    wid = audit_run.get(state, again_of)["workspaceId"]
    entries = decisions.read(state)
    members = _members(state, wid, campaign)
    completed = {item["auditId"] for item in _completed(members)}
    latest = _latest_decisions(entries)
    suggestions = [{"obligationId": obligation, "feedback": entry["reason"], "entryDigest": entry["digest"]}
                   for (aid, obligation), entry in sorted(latest.items())
                   if aid == again_of and entry["choice"] == "suggest"]
    answers = {}
    for entry in reversed(entries):
        if entry["kind"] == decisions.INTENT_ANSWER and entry["subject"]["auditId"] in completed:
            answers.setdefault(entry["subject"]["questionId"], entry)
    answered = []
    for question_id, entry in sorted(answers.items()):
        aid = entry["subject"]["auditId"]
        text = next(item["question"] for item in audit_run.result(state, aid)["questions"]
                    if item["questionId"] == question_id)
        answered.append({"questionId": question_id, "question": text, "answer": entry["reason"],
                         "auditId": aid, "entryDigest": entry["digest"]})
    carried = None
    for item in reversed(members):
        manifest = Path(state) / "audits" / item["auditId"] / "reviewed" / "manifest.json"
        if manifest.is_file():
            body = evidence.read_json(manifest)
            carried = {"fromAudit": item["auditId"], "checkpoint": body["checkpoint"],
                       "files": [{"path": file["path"], "sha256": file["sha256"]} for file in body["files"]]}
            break
    return {"version": 1, "campaignId": campaign, "againOf": again_of, "suggestions": suggestions,
            "answers": answered, "carried": carried}


def status(state: Path, wid: str) -> dict:
    """The workspace's campaign for campaign.get: its runs, the stop rule, and whether Run Again is allowed."""
    entries = decisions.read(state)
    campaign = _approval(entries, wid)["subjectDigest"]
    members = _members(state, wid, campaign)
    completed = _completed(members)
    latest = _latest_decisions(entries)
    runs = []
    for item in members:
        run = {"auditId": item["auditId"], "run": item["run"], "againOf": item["againOf"],
               "status": item["status"], "passed": False, "rules": []}
        if item.get("exitCode") is not None:
            run["exitCode"] = item["exitCode"]
        if item["status"] == "completed":
            run["rules"] = _rules(state, item["auditId"], latest)
            run["passed"] = all(rule["status"] == "pass" for rule in run["rules"])
        runs.append(run)
    return {"campaignId": campaign, "workspaceId": wid, "cap": CAP, "runs": runs,
            "stop": _stop(state, completed, latest), "again": _again(state, campaign, members, latest)}


def _again(state: Path, campaign: str, members: list[dict], latest: dict) -> dict:
    """Run Again from the latest completed run: allowed, or the first campaign refusal as its detail."""
    completed = _completed(members)
    if not completed:
        return {"allowed": False, "from": None}
    last = completed[-1]["auditId"]
    active = any(item["status"] in audit_run.ACTIVE for item in members)
    detail = ACTIVE_MESSAGE if active else _closed(state, completed, latest)
    if detail is not None:
        return {"allowed": False, "from": last, "detail": detail}
    context = owner_context(state, campaign, last)
    fas = context["carried"]
    return {"allowed": True, "from": last,
            "carries": {"suggestions": len(context["suggestions"]), "answers": len(context["answers"]),
                        "fasFrom": None if fas is None else fas["fromAudit"]}}
