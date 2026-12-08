"""Decision journal reads: the chain rules, request identities and the standing review state.

Every human decision is one line of STATE/decisions/journal.jsonl. A line is valid only when it is
the canonical JSON of its entry, its digest is correct, and the chain of sequence numbers, previous
digests, kind schemas, transitions, approvals and request IDs holds. A malformed journal blocks every
decision. This module only reads; decision_store.py is the only writer.
"""

import fcntl
import os
import re
import stat
from datetime import datetime, timedelta
from pathlib import Path

from . import evidence, records
from .canonical import decode_json, digest, json_bytes

APPROVAL = "contract.approval"
ACCEPTANCE = "acceptance"
REVIEW = "review"
SCOPE_APPROVAL = "scope.approval"
RULE_DECISION = "rule.decision"
INTENT_ANSWER = "intent.answers"
POLARIS_APPROVAL = "polaris.approval"
POLARIS_ACCEPTANCE = "polaris.acceptance"
CHOICES = {
    APPROVAL: ("approve",),
    ACCEPTANCE: ("accept",),
    REVIEW: ("reject", "defer", "resume"),
    SCOPE_APPROVAL: ("approve",),
    RULE_DECISION: ("approve", "suggest", "unresolved"),
    INTENT_ANSWER: ("answer",),
    POLARIS_APPROVAL: ("approve",),
    POLARIS_ACCEPTANCE: ("accept",),
}
ACTORS = frozenset({"cli_tty", "duke_local_operator"})
GENESIS = "0" * 64
JOURNAL = "journal.jsonl"
_REQUEST_ID = re.compile(r"[A-Za-z0-9_-]{1,128}")
_SHA256 = re.compile(r"[a-f0-9]{64}")
_FULL_COMMIT = re.compile(r"(?:[a-f0-9]{40}|[a-f0-9]{64})")
_SCOPE_KEYS = ("repo", "base", "contract_digest")
_EVALUATION_KEYS = {"runId", "manifest", "revision", "scope", "approval"}
_BASE_KEYS = {"seq", "prev", "at", "kind", "subject", "subjectDigest", "choice", "requestId", "actor", "digest"}
_REVIEW_STATE = {"reject": "reject", "defer": "defer", "resume": "pending"}
_ABSOLUTE_PATH = re.compile(r"/[^\x00]*")
_WORKSPACE_ID = re.compile(r"[a-f0-9]{8}-[a-f0-9]{4}-[a-f0-9]{4}-[a-f0-9]{4}-[a-f0-9]{12}")
_AUDIT_ID = re.compile(r"[a-f0-9]{32}")
_IMAGE_ID = re.compile(r"sha256:[a-f0-9]{64}")
_QUESTION_ID = re.compile(r"Q-[a-f0-9]{10}")
_OBLIGATION_ID = re.compile(r"[A-Za-z0-9][A-Za-z0-9_.-]{0,79}")
_SCOPE_APPROVAL_PATTERNS = {
    "workspaceId": _WORKSPACE_ID, "copy": _ABSOLUTE_PATH, "revision": _FULL_COMMIT, "scopeDigest": _SHA256,
    "fasDigest": _SHA256, "workspaceDigest": _SHA256, "imageId": _IMAGE_ID,
}
_RULE_DECISION_PATTERNS = {"auditId": _AUDIT_ID, "obligationId": _OBLIGATION_ID, "compositionDigest": _SHA256}
_INTENT_ANSWER_PATTERNS = {"auditId": _AUDIT_ID, "questionId": _QUESTION_ID, "reportDigest": _SHA256}
_POLARIS_PATTERNS = {
    POLARIS_APPROVAL: {"spec": _ABSOLUTE_PATH, "contractDigest": _SHA256},
    POLARIS_ACCEPTANCE: {"spec": _ABSOLUTE_PATH, "runId": evidence.RUN_ID, "manifest": _SHA256,
                         "revision": _FULL_COMMIT, "contractDigest": _SHA256, "approval": _SHA256},
}
# The target is what a Polaris decision is about. A repeated requestId must name the same target.
POLARIS_TARGET = {POLARIS_APPROVAL: ("spec",), POLARIS_ACCEPTANCE: ("spec", "runId")}
# Kinds whose entry carries a reason, and the (kind, choice) pairs that need a non-blank one.
REASON_KINDS = {REVIEW, RULE_DECISION, INTENT_ANSWER}
_NEEDS_REASON = {
    (REVIEW, "reject"), (REVIEW, "defer"), (RULE_DECISION, "suggest"), (INTENT_ANSWER, "answer"),
}


class DecisionError(ValueError):
    """A refused decision. code is the wire error code: invalid_request, conflict, stale, not_found or internal."""

    def __init__(self, code: str, message: str):
        super().__init__(message)
        self.code = code


def check_request_id(value) -> str:
    if not isinstance(value, str) or not _REQUEST_ID.fullmatch(value):
        raise ValueError("Invalid requestId")
    return value


def directory(state: Path) -> Path:
    return state / "decisions"


def _scope_ok(scope) -> bool:
    return (
        isinstance(scope, dict)
        and set(scope) == set(_SCOPE_KEYS)
        and all(isinstance(value, str) and value for value in scope.values())
        and os.path.isabs(scope["repo"])
        and _FULL_COMMIT.fullmatch(scope["base"]) is not None
        and _SHA256.fullmatch(scope["contract_digest"]) is not None
    )


def _matches(value, patterns: dict) -> bool:
    """True when value is a dict with exactly the keys of patterns and each value is a string that fully matches."""
    return (isinstance(value, dict) and set(value) == set(patterns)
            and all(isinstance(value[key], str) and pattern.fullmatch(value[key]) is not None
                    for key, pattern in patterns.items()))


def _check_subject(kind: str, subject) -> None:
    if kind == APPROVAL:
        # The subject is the approval payload (records.Approval) for one project scope.
        if not isinstance(subject, dict) or set(subject) != {*_SCOPE_KEYS, "approved_at"}:
            raise ValueError("invalid approval subject")
        records.check(records.Approval, subject)
        if not _scope_ok({key: subject[key] for key in _SCOPE_KEYS}):
            raise ValueError("invalid approval scope")
        return
    if kind == SCOPE_APPROVAL:
        if not _matches(subject, _SCOPE_APPROVAL_PATTERNS):
            raise ValueError("invalid scope approval subject")
        return
    if kind == RULE_DECISION:
        if not _matches(subject, _RULE_DECISION_PATTERNS):
            raise ValueError("invalid rule decision subject")
        return
    if kind == INTENT_ANSWER:
        if not _matches(subject, _INTENT_ANSWER_PATTERNS):
            raise ValueError("invalid intent answer subject")
        return
    if kind in _POLARIS_PATTERNS:
        if not _matches(subject, _POLARIS_PATTERNS[kind]):
            raise ValueError(f"invalid {kind} subject")
        return
    # Candidate subjects are the reviewed evaluation of one saved run under one approval.
    if not isinstance(subject, dict) or set(subject) != _EVALUATION_KEYS:
        raise ValueError("invalid evaluation subject")
    approval, scope = subject["approval"], subject["scope"]
    if (not _scope_ok(scope) or not evidence.RUN_ID.fullmatch(subject["runId"])
            or _SHA256.fullmatch(subject["manifest"]) is None
            or _FULL_COMMIT.fullmatch(subject["revision"]) is None):
        raise ValueError("invalid evaluation subject")
    records.check(records.Approval, approval)
    if set(approval) != {*_SCOPE_KEYS, "approved_at"} or any(approval[k] != v for k, v in scope.items()):
        raise ValueError("invalid evaluation approval")


def digest_of(entry: dict) -> str:
    """The digest that names an entry: sha256 of its canonical JSON without the digest field."""
    return digest(json_bytes({key: value for key, value in entry.items() if key != "digest"}))


def parse(line: bytes) -> dict:
    """Decode one journal line and refuse anything that is not exactly the canonical entry."""
    entry = decode_json(line, limit=None)
    if not isinstance(entry, dict) or json_bytes(entry) != line:
        raise ValueError("line is not canonical JSON")
    kind, choice = entry.get("kind"), entry.get("choice")
    if kind not in CHOICES or choice not in CHOICES[kind]:
        raise ValueError("unknown kind or choice")
    if set(entry) != _BASE_KEYS | ({"reason"} if kind in REASON_KINDS else set()):
        raise ValueError("unexpected entry keys")
    if type(entry["seq"]) is not int or not isinstance(entry["prev"], str):
        raise ValueError("invalid sequence or previous hash")
    stamp = datetime.fromisoformat(entry["at"])
    if stamp.utcoffset() != timedelta(0):
        raise ValueError("time is not UTC")
    if entry["actor"] not in ACTORS:
        raise ValueError("unknown actor")
    check_request_id(entry["requestId"])
    _check_subject(kind, entry["subject"])
    if entry["subjectDigest"] != digest(json_bytes(entry["subject"])):
        raise ValueError("subject digest mismatch")
    if entry["digest"] != digest_of(entry):
        raise ValueError("entry digest mismatch")
    if kind in REASON_KINDS:
        reason = entry["reason"]
        if (not isinstance(reason, str) or len(reason) > 2000 or "\x00" in reason
                or ((kind, choice) in _NEEDS_REASON and not reason.strip())):
            raise ValueError("invalid reason")
    return entry


def _fresh() -> dict:
    return {"review": "pending", "entry": None, "acceptance": None}


def _allowed(state: dict, kind: str, choice: str) -> bool:
    """A candidate accepts once, from pending. Reject and defer start from pending, resume from defer."""
    if state["acceptance"] is not None:
        return False
    if kind == ACCEPTANCE:
        return state["review"] == "pending"
    return state["review"] == ("defer" if choice == "resume" else "pending")


def _advance(state: dict, entry: dict) -> None:
    if entry["kind"] == ACCEPTANCE:
        state["acceptance"] = entry
    else:
        state["review"] = _REVIEW_STATE[entry["choice"]]
        state["entry"] = entry


class Chain:
    """Checks entries in order against the chain rules. The reader and the writer both run it."""

    def __init__(self):
        self.count = 0
        self.prev = GENESIS
        self.request_ids = set()
        self.approved_scopes = set()
        self.scope_approvals = set()
        self.rule_choices = {}  # the latest choice for each (auditId, obligationId)
        self.answered = set()  # each (auditId, questionId) that has an answer
        self.polaris_approvals = {}  # each polaris.approval digest, with its contractDigest
        self.polaris_runs = set()  # each run that has a polaris.acceptance
        self.states = {}

    def check(self, entry: dict) -> None:
        """Raise ValueError unless entry may follow the entries already checked, then record it."""
        if entry["seq"] != self.count + 1 or entry["prev"] != self.prev:
            raise ValueError("sequence or chain broken")
        if entry["requestId"] in self.request_ids:
            raise ValueError("Request ID already used for another decision")
        if entry["kind"] == APPROVAL:
            # approved_at is time, not identity. A scope is the project scope with its contract_digest, so
            # one scope has one approval, and a changed contract is a new scope that can be approved.
            scope = tuple(entry["subject"][key] for key in _SCOPE_KEYS)
            if scope in self.approved_scopes:
                raise ValueError("Contract is already approved")
            self.approved_scopes.add(scope)
        elif entry["kind"] == SCOPE_APPROVAL:
            if entry["subjectDigest"] in self.scope_approvals:
                raise ValueError("Scope is already approved")
            self.scope_approvals.add(entry["subjectDigest"])
        elif entry["kind"] == RULE_DECISION:
            key = (entry["subject"]["auditId"], entry["subject"]["obligationId"])
            last = self.rule_choices.get(key)
            if last not in (None, "unresolved"):
                raise ValueError("Rule already has a decision")
            self.rule_choices[key] = entry["choice"]
        elif entry["kind"] == INTENT_ANSWER:
            key = (entry["subject"]["auditId"], entry["subject"]["questionId"])
            if key in self.answered:
                raise ValueError("Question already answered for this run")
            self.answered.add(key)
        elif entry["kind"] == POLARIS_APPROVAL:
            contract = entry["subject"]["contractDigest"]
            if contract in self.polaris_approvals.values():
                raise ValueError("Contract is already approved")
            self.polaris_approvals[entry["digest"]] = contract
        elif entry["kind"] == POLARIS_ACCEPTANCE:
            subject = entry["subject"]
            if subject["runId"] in self.polaris_runs:
                raise ValueError("Run is already accepted")
            if self.polaris_approvals.get(subject["approval"]) != subject["contractDigest"]:
                raise ValueError("Acceptance does not name the approval of its contract")
            self.polaris_runs.add(subject["runId"])
        else:
            state = self.states.setdefault(entry["subjectDigest"], _fresh())
            if not _allowed(state, entry["kind"], entry["choice"]):
                raise ValueError("Decision is not valid for the current review state")
            _advance(state, entry)
        self.count += 1
        self.prev = entry["digest"]
        self.request_ids.add(entry["requestId"])


def read(state: Path) -> list[dict]:
    """Return every entry after validating the whole chain. An absent journal is empty."""
    try:
        fd = os.open(directory(state) / JOURNAL, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK)
    except FileNotFoundError:
        return []
    except OSError as exc:
        raise ValueError("Decision journal is unreadable") from exc
    entries, chain = [], Chain()
    with os.fdopen(fd, "rb") as stream:
        if not stat.S_ISREG(os.fstat(stream.fileno()).st_mode):
            raise ValueError("Decision journal is not a regular file")
        fcntl.flock(stream, fcntl.LOCK_SH)  # waits for an append in progress
        for line in stream:
            if not line.endswith(b"\n"):  # an unterminated tail is a write that never completed
                break
            try:
                entry = parse(line)
                chain.check(entry)
            except (ValueError, TypeError, KeyError) as exc:
                raise ValueError(f"Decision journal is invalid at entry {chain.count + 1}: {exc}") from None
            entries.append(entry)
    return entries


def find(entries: list[dict], request_id: str) -> dict | None:
    return next((entry for entry in entries if entry["requestId"] == request_id), None)


def request_identity(kind: str, subject: dict, run_id: str | None, choice: str, reason: str | None) -> tuple:
    """What a repeated requestId must match. An approval's approved_at is time, not identity."""
    return (kind, subject, run_id, choice, reason)


def subject_identity(kind: str, subject: dict, choice: str, reason: str | None) -> tuple:
    if kind in (SCOPE_APPROVAL, RULE_DECISION):
        return request_identity(kind, subject, None, choice, reason)
    if kind in POLARIS_TARGET:
        target = {key: subject[key] for key in POLARIS_TARGET[kind]}
        return request_identity(kind, target, subject.get("runId"), choice, reason)
    if kind == INTENT_ANSWER:  # the report digest is not part of the identity
        question = {key: subject[key] for key in ("auditId", "questionId")}
        return request_identity(kind, question, None, choice, reason)
    scope = {key: subject[key] for key in _SCOPE_KEYS} if kind == APPROVAL else subject["scope"]
    return request_identity(kind, scope, subject.get("runId"), choice, reason)


def standing(entries: list[dict], subject: dict) -> dict:
    """Review status, the latest review entry and the acceptance entry for one candidate subject."""
    key = digest(json_bytes(subject))
    state = _fresh()
    for entry in entries:
        if entry["kind"] in (REVIEW, ACCEPTANCE) and entry["subjectDigest"] == key:
            _advance(state, entry)
    return state


def allowed(state: dict, kind: str, choice: str) -> bool:
    return _allowed(state, kind, choice)


def current_approval(entries: list[dict], scope: dict) -> dict | None:
    """The approval entry for this exact scope, or None. The chain allows at most one per scope."""
    return next((entry for entry in entries if entry["kind"] == APPROVAL
                 and {key: entry["subject"][key] for key in _SCOPE_KEYS} == scope), None)
