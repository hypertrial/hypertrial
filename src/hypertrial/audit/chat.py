"""Audit chat: questions about an audit's report and artifacts, answered by one metered Generator call.

The chat can read and can propose. A reply may propose CAS edits, validated here with the rules cas.edit applies; nothing is
applied until a person sends them through cas.edit. Links are kept only when the digest is a stored record. Every turn is a
ChatTurn record with a chat event, so the thread is part of the audit's store, and the call is journaled like any other.
"""

import time
from collections.abc import Callable

from pydantic import ValidationError

from ..canonical import decode_json
from . import cas, engine
from .agents import AgentStop, Backend
from .cas import Wire
from .human import citable
from .ledger import ref_of
from .records import (
    DIGEST,
    Audit,
    CasVersion,
    ChatLink,
    ChatTurn,
    Claim,
    FasVersion,
    Finding,
    Gap,
    Obligation,
    Report,
)
from .store import Store

TURNS = 10  # the most recent turns the answer is given
MENTIONS = 8  # the claims whose sources a message may bring in
EMPTY_REPLY = (
    "I have no answer to that yet."  # a reply with no text is said plainly, not stored as nothing
)
CHAT_TASK = "chat.answer"
CHAT_SCHEMA = {
    "type": "object",
    "properties": {
        "reply": {"type": "string"},
        "links": {
            "type": "array",
            "items": {
                "type": "object",
                "properties": {
                    "digest": {"type": "string"},
                    "kind": {"type": "string"},
                    "label": {"type": "string"},
                },
                "required": ["digest", "kind", "label"],
                "additionalProperties": False,
            },
        },
        "edits": {
            "type": "array",
            "items": {"type": "string", "description": "one CAS edit, as JSON text"},
        },
    },
    "required": [
        "reply",
        "links",
        "edits",
    ],  # all-required, as Claude structured output needs: [] means none
    "additionalProperties": False,
}


class ChatLinkOut(Wire):
    digest: str
    kind: str
    label: str


class ChatOut(Wire):
    reply: str
    links: list[ChatLinkOut] = []
    # each a cas.edit as JSON text: decoded and validated before any of it is offered
    edits: list[str] = []


class Refused(ValueError):
    """A chat request that cannot be answered now, with the wire code and a plain reason."""

    def __init__(self, code: str, message: str) -> None:
        super().__init__(message)
        self.code = code


def _index(ctx: engine.Context) -> dict:
    """A compact index of the audit's artifacts: ids, statements and digests, which the answer may link."""
    head = ctx.head()
    index: dict = {}
    if head.cas is not None:
        version = ctx.get(head.cas, CasVersion)
        content = cas.load(ctx, version)
        ids = cas.ids_of(content.assumptions)
        index["claims"] = [
            # The whole claim, not only its text: an update_claim edit replaces the claim, so it must be able to copy it.
            {"digest": digest, **cas.claim_wire(claim, ids)}
            for digest, claim in zip(version.claims, content.claims, strict=True)
        ]
        index["assumptions"] = cas.assumptions_wire(content)
    if head.fas is not None:
        fas = ctx.get(head.fas, FasVersion)
        index["obligations"] = [
            {"digest": digest, "ref": ref_of(item), "statement": item.statement}
            for digest in fas.obligations
            for item in [ctx.get(digest, Obligation)]
        ]
    if head.report is not None:
        report = ctx.get(head.report, Report)
        index["results"] = [
            {"obligation": row.obligation, "result": str(row.result), "fresh": row.fresh}
            for row in report.results
        ]
        index["findings"] = [
            {
                "digest": digest,
                "id": item.id,
                "obligation": item.obligation,
                "verdict": str(item.verdict),
                "state": str(item.state),
                "statement": item.statement,
            }
            for digest in report.findings
            for item in [ctx.get(digest, Finding)]
        ]
        index["gaps"] = [
            {"digest": digest, "ref": item.ref, "label": str(item.label), "reason": item.reason}
            for digest in report.gaps
            for item in [ctx.get(digest, Gap)]
        ]
    return index


def _mentioned(ctx: engine.Context, message: str) -> list[Claim]:
    """The claims the message names by ID: their sources are read, bounded."""
    head = ctx.head()
    if head.cas is None:
        return []
    lowered = message.lower()
    mentioned = []
    for digest in ctx.get(head.cas, CasVersion).claims:
        claim = ctx.get(digest, Claim)
        if claim.id.lower() in lowered:
            mentioned.append(claim)
    return mentioned[:MENTIONS]


def _sources(ctx: engine.Context, claims: list[Claim]):
    """The sources the mentioned claims cite, and nothing else: a message reads what it names, not the whole scope."""
    cited = dict.fromkeys(
        (source.path, source.lines) for claim in claims for source in claim.sources
    )
    return [ctx.source(path, lines) for path, lines in cited]


def _link(store: Store, raw: ChatLinkOut) -> ChatLink | None:
    """A link the reply may keep: its digest is a stored record, and its fields are plain."""
    if DIGEST.fullmatch(raw.digest) is None or not store.has(raw.digest):
        return None
    try:
        return ChatLink(digest=raw.digest, kind=raw.kind, label=raw.label)
    except ValidationError:
        return None


def _wire(turn: ChatTurn) -> dict:
    """A turn for the wire: the reply's text and links, with the proposed edits when the reply offers any."""
    wire: dict = {
        "role": turn.role,
        "text": turn.text,
        "links": [
            {"digest": link.digest, "kind": link.kind, "label": link.label} for link in turn.links
        ],
    }
    if turn.proposed_base is not None:
        wire["proposedEdits"] = {"baseDigest": turn.proposed_base, "edits": turn.proposed_edits}
    return wire


def _reply(turn: ChatTurn) -> dict:
    """What chat.send returns: the assistant's reply, its links, and any proposed edits."""
    wire = _wire(turn)
    return {"reply": wire["text"], "links": wire["links"]} | (
        {"proposedEdits": wire["proposedEdits"]} if "proposedEdits" in wire else {}
    )


def send(
    state,
    store: Store,
    message: str,
    make_backend: Callable[[Audit, float], Backend],
) -> dict:
    """Answer one message. The run lock is held for the call, so a run in progress refuses it; the call spends the audit's
    budget, and a dollar budget that is used up refuses it with a plain reason."""
    head = store.head()
    with engine.run_lock(store):
        audit = store.get(head.audit, Audit)
        meter = engine.read_meter(store)
        spent = engine.settled_spend(store, meter)
        if audit.budget.dollars - spent <= 0:
            raise Refused(
                "conflict",
                "The audit's dollar budget is used up; raise the budget to ask a question",
            )
        backend = make_backend(audit, spent)
        engine_ = engine.Engine(
            store,
            clock=time.monotonic,
            cancelled=lambda: None,
            approvals=engine.JournalApprovals(state, store.path.name),
        )
        ctx = engine_.context_for(audit, meter, backend)
        turns = [
            store.get(event.record, ChatTurn) for event in store.events() if event.kind == "chat"
        ][-TURNS:]
        artifact = {
            "message": message,
            "turns": [{"role": turn.role, "text": turn.text} for turn in turns],
            "index": _index(ctx),
            # The vocabulary the task promises: without it the Generator cannot write an edit that validates.
            "edit_vocabulary": cas.EDITS.json_schema(),
        }
        try:
            answer = ctx.ask(
                "generator",
                CHAT_TASK,
                artifact=artifact,
                schema=CHAT_SCHEMA,
                sources=_sources(ctx, _mentioned(ctx, message)),
                parse=ChatOut.model_validate,
            )
        except AgentStop as exc:
            raise Refused("conflict", exc.reason) from exc
        links = [kept for raw in answer.links if (kept := _link(store, raw)) is not None]
        reply = answer.reply.strip() or EMPTY_REPLY
        base, edits = None, []
        if answer.edits:
            try:
                if head.cas is None:
                    raise ValueError("there is no CAS to edit yet")
                decoded = [decode_json(text) for text in answer.edits]
                cas.apply_edits(
                    cas.load(store, store.get(head.cas, CasVersion)),
                    cas.EDITS.validate_python(decoded),
                    citable(store, audit),
                )
            except ValueError as exc:
                reply += f"\n\n(The proposed specification edits are not valid, so they are not offered: {cas.reason(exc)})"
            else:
                base, edits = head.cas, decoded
        named = [link.digest for link in links] + ([base] if base else [])
        # Both turns are validated before either is stored, so a refusal never leaves the question without its answer.
        assistant_turn = ChatTurn(
            role="assistant",
            text=reply,
            links=links,
            proposed_base=base,
            proposed_edits=edits,
            depends=list(dict.fromkeys(named)),
        )
        human = store.put(ChatTurn(role="human", text=message))
        store.record_event("chat", human, "human")
        assistant = store.put(assistant_turn)
        store.record_event("chat", assistant, "assistant")
    return _reply(store.get(assistant, ChatTurn))


def history(store: Store) -> list[dict]:
    return [
        _wire(store.get(event.record, ChatTurn)) for event in store.events() if event.kind == "chat"
    ]
