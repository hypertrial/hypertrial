import errno
import hashlib
import os
import stat
from pathlib import Path

import pytest
from builders import (
    FAKE_DIGEST,
    assumption,
    audit,
    cas,
    check,
    claim,
    fas,
    finding,
    gap,
    obligation,
    report,
    result_row,
    run,
)

from hypertrial import state as state_module
from hypertrial.audit import store as store_module
from hypertrial.audit.records import (
    Audit,
    CheckOutcome,
    Claim,
    Detection,
    Finding,
    Guidance,
    MutationControl,
    MutationOperator,
    MutationRun,
    Report,
    RunOutcome,
)
from hypertrial.audit.store import Store, list_audits
from hypertrial.canonical import json_bytes


@pytest.fixture
def state(tmp_path):
    path = tmp_path / "state"
    path.mkdir(mode=0o700)
    return path


@pytest.fixture
def store(state):
    return Store.create(state, audit())


@pytest.fixture
def chain(store):
    """claim c1 and an unrelated claim c2; c1 -> obligation -> check -> run -> finding."""
    c1 = store.put(claim(id="c1"))
    c2 = store.put(claim(id="c2", text="Unrelated."))
    obl = store.put(obligation(depends=[c1]))
    chk = store.put(check(depends=[obl]))
    run_digest = store.put(run(check=chk))
    fnd = store.put(finding(runs=[run_digest]))
    return {"c1": c1, "c2": c2, "obl": obl, "chk": chk, "run": run_digest, "fnd": fnd}


def _record_path(store, digest):
    return store.path / "records" / f"{digest}.json"


def test_put_and_get_round_trip(store):
    original = claim()
    assert store.get(store.put(original), Claim) == original


def test_digest_is_the_sha256_of_the_canonical_bytes(store):
    original = claim()
    digest = store.put(original)
    data = json_bytes(original.model_dump(mode="json"))
    assert digest == hashlib.sha256(data).hexdigest()
    assert _record_path(store, digest).read_bytes() == data


def test_equal_content_is_stored_once(store):
    first = store.put(claim())
    assert store.put(claim()) == first
    assert len(list((store.path / "records").iterdir())) == 2  # the audit and the claim


def test_tampered_record_is_rejected(store):
    digest = store.put(claim())
    path = _record_path(store, digest)
    path.write_bytes(path.read_bytes().replace(b"arrival", b"departure"))
    with pytest.raises(ValueError, match="does not match its digest"):
        store.get(digest, Claim)


def test_unknown_and_malformed_digests_are_refused(store):
    with pytest.raises(FileNotFoundError):
        store.get("0" * 64, Claim)
    with pytest.raises(ValueError, match="invalid record digest"):
        store.get("../head", Claim)


def test_read_json_returns_the_raw_record_and_refuses_tampering_and_unknown_digests(store):
    digest = store.put(claim())
    assert store.read_json(digest) == claim().model_dump(mode="json")
    path = _record_path(store, digest)
    path.write_bytes(path.read_bytes().replace(b"arrival", b"departure"))
    with pytest.raises(ValueError, match="does not match its digest"):
        store.read_json(digest)
    with pytest.raises(FileNotFoundError):
        store.read_json("0" * 64)


def test_put_refuses_a_dependency_that_is_not_stored(store):
    with pytest.raises(ValueError, match="unknown digest"):
        store.put(obligation(depends=[FAKE_DIGEST]))


def test_put_refuses_a_duplicate_dependency(store, chain):
    with pytest.raises(ValueError, match="duplicate dependency"):
        store.put(obligation(id="o2", depends=[chain["c1"], chain["c1"]]))


# A1: staleness edges agree with the names each record states.


def test_an_obligation_depends_on_exactly_the_claims_it_names(store, chain):
    with pytest.raises(ValueError, match="exactly the claims it names"):
        store.put(obligation(id="o2", claim_ids=["c1"], depends=[chain["c2"]]))
    with pytest.raises(ValueError, match="exactly the claims it names"):
        store.put(obligation(id="o2", claim_ids=["c1", "c2"], depends=[chain["c1"]]))
    with pytest.raises(ValueError, match="not a stored Claim"):
        store.put(obligation(id="o2", depends=[chain["chk"]]))


def test_a_check_depends_on_exactly_the_obligations_it_names(store, chain):
    second = store.put(obligation(id="o2", depends=[chain["c1"]]))
    with pytest.raises(ValueError, match="exactly the obligations it names"):
        store.put(check(id="chk2", obligations=["o1@1", "o2@1"], depends=[chain["obl"]]))
    with pytest.raises(ValueError, match="exactly the obligations it names"):
        store.put(check(id="chk2", obligations=["o1@1"], depends=[second]))
    with pytest.raises(ValueError, match="not a stored Obligation"):
        store.put(check(id="chk2", depends=[chain["c1"]]))
    store.put(check(id="chk2", obligations=["o1@1", "o2@1"], depends=[chain["obl"], second]))


def test_a_run_depends_on_a_stored_check(store, chain):
    with pytest.raises(ValueError, match="not a stored Check"):
        store.put(run(check=chain["c1"]))


def test_a_finding_needs_its_obligation_tested_by_one_of_its_runs(store, chain):
    with pytest.raises(ValueError, match="no check of the finding's runs tests o9@1"):
        store.put(finding(id="f2", obligation="o9@1", runs=[chain["run"]]))
    store.put(finding(id="f2", obligation="o1@1", runs=[chain["run"]]))


def test_a_gap_ref_must_name_one_of_its_dependencies(store, chain):
    with pytest.raises(ValueError, match="not one of its dependencies"):
        store.put(gap(ref="o9@1", depends=[chain["obl"]]))
    with pytest.raises(ValueError, match="not one of its dependencies"):
        store.put(gap(ref="o1@1", depends=[]))
    assert store.put(gap(ref="o1@1", depends=[chain["obl"]]))
    assert store.put(gap(ref="c1", depends=[chain["c1"]]))


def test_a_cas_version_lists_every_assumption_its_claims_cite(store):
    rests = store.put(assumption(id="a1"))
    cites = store.put(claim(id="c9", assumptions=[rests]))
    with pytest.raises(ValueError, match="claim assumption names"):
        store.put(cas(claims=[cites]))
    assert store.put(cas(claims=[cites], assumptions=[rests]))


def test_a_cas_version_has_unique_claim_ids_and_resolving_references(store, chain):
    other_c1 = store.put(claim(id="c1", text="Another claim with the same ID."))
    with pytest.raises(ValueError, match="duplicate claim ID"):
        store.put(cas(claims=[chain["c1"], other_c1]))
    with pytest.raises(ValueError, match="coverage names"):
        store.put(
            cas(
                claims=[chain["c1"]],
                coverage={"src/queue.py": {"status": "mapped", "claim_ids": ["c9"]}},
            )
        )
    with pytest.raises(ValueError, match="held intent names"):
        store.put(
            cas(
                claims=[chain["c1"]],
                held=[
                    {
                        "kind": "question",
                        "question": "is it FIFO?",
                        "consequence": "FIFO breaks.",
                        "material": True,
                        "affected_claim_ids": ["c9"],
                    }
                ],
            )
        )
    with pytest.raises(ValueError, match="claim merge names"):
        store.put(cas(claims=[chain["c1"]], merges={"c0": ["c9"]}))
    store.put(
        cas(
            claims=[chain["c1"]],
            coverage={"src/queue.py": {"status": "mapped", "claim_ids": ["c1"]}},
            held=[
                {
                    "kind": "question",
                    "question": "is it FIFO?",
                    "consequence": "FIFO breaks.",
                    "material": True,
                    "affected_claim_ids": ["c1"],
                }
            ],
            merges={"c0": ["c1"]},
        )
    )


def test_a_fas_version_derives_from_a_stored_cas_and_its_merges_resolve(store, chain):
    cas_digest = store.put(cas(claims=[chain["c1"]]))
    with pytest.raises(ValueError, match="not a stored CasVersion"):
        store.put(fas(cas=chain["c1"], obligations=[chain["obl"]]))
    with pytest.raises(ValueError, match="obligation merge names"):
        store.put(fas(cas=cas_digest, obligations=[chain["obl"]], merges={"o0@1": ["o9@1"]}))
    store.put(fas(cas=cas_digest, obligations=[chain["obl"]], merges={"o0@1": ["o1@1"]}))


def test_a_report_depends_on_stored_findings_gaps_and_replay_runs(store, chain):
    cas_digest = store.put(cas(claims=[chain["c1"]]))
    fas_digest = store.put(fas(cas=cas_digest, obligations=[chain["obl"]]))
    gap_digest = store.put(gap(ref="o1@1", depends=[chain["obl"]]))
    row = result_row(replay=[chain["run"]])
    with pytest.raises(ValueError, match="not a stored Finding"):
        store.put(
            report(
                cas=cas_digest,
                fas=fas_digest,
                findings=[chain["c1"]],
                results=[row],
                depends=[cas_digest, fas_digest, chain["c1"], chain["run"]],
            )
        )
    with pytest.raises(ValueError, match="unknown digest"):
        unknown = "0" * 64
        store.put(
            report(
                cas=cas_digest,
                fas=fas_digest,
                results=[result_row(replay=[unknown])],
                depends=[cas_digest, fas_digest, unknown],
            )
        )
    draft = store.put(
        report(
            cas=cas_digest,
            fas=fas_digest,
            findings=[chain["fnd"]],
            gaps=[gap_digest],
            results=[row],
            depends=[cas_digest, fas_digest, chain["fnd"], gap_digest, chain["run"]],
        )
    )
    published = store.put(
        report(
            cas=cas_digest,
            fas=fas_digest,
            findings=[chain["fnd"]],
            gaps=[gap_digest],
            results=[row],
            state="published",
            frozen_digest=draft,
            depends=[cas_digest, fas_digest, chain["fnd"], gap_digest, chain["run"], draft],
        )
    )
    with pytest.raises(ValueError, match="freezes a draft"):
        store.put(
            report(
                cas=cas_digest,
                fas=fas_digest,
                findings=[chain["fnd"]],
                gaps=[gap_digest],
                results=[row],
                state="published",
                frozen_digest=published,
                depends=[cas_digest, fas_digest, chain["fnd"], gap_digest, chain["run"], published],
            )
        )


# A5 and A9: head pointers name stored records of the right kind, and are checked on read.


def test_head_names_the_audit_and_moves_pointers_independently(store):
    head = store.head()
    assert store.get(head.audit, Audit) == audit()
    cas_digest = store.put(cas())
    moved = store.set_head(cas=cas_digest)
    assert moved.audit == head.audit
    assert moved.cas == cas_digest
    assert moved.fas is None and moved.report is None


def test_head_records_the_approved_cas_separately(store):
    cas_digest = store.put(cas())
    assert store.head().approved_cas is None
    approved = store.set_head(approved_cas=cas_digest)
    assert approved.approved_cas == cas_digest
    assert store.head() == approved
    with pytest.raises(ValueError):
        store.set_head(approved_cas=store.put(claim()))


def test_head_refuses_a_pointer_to_a_record_of_another_kind(store):
    with pytest.raises(ValueError):
        store.set_head(cas=store.put(claim()))


def test_head_refuses_an_unknown_record(store):
    with pytest.raises(FileNotFoundError):
        store.set_head(report="0" * 64)


def test_head_reads_fail_when_a_pointer_is_no_longer_stored(store):
    cas_digest = store.put(cas())
    store.set_head(cas=cas_digest)
    _record_path(store, cas_digest).unlink()
    with pytest.raises(FileNotFoundError):
        store.head()


def test_failed_head_write_keeps_the_previous_head(store, monkeypatch):
    before = store.head()
    cas_digest = store.put(cas())

    def fail(self, target):
        raise OSError("disk unavailable")

    monkeypatch.setattr(Path, "replace", fail)
    with pytest.raises(OSError):
        store.set_head(cas=cas_digest)
    monkeypatch.undo()
    assert store.head() == before
    assert sorted(p.name for p in store.path.iterdir()) == ["events.jsonl", "head.json", "records"]


def test_directories_are_owner_only_and_files_are_owner_read_write(store):
    assert stat.S_IMODE(store.path.stat().st_mode) == 0o700
    assert stat.S_IMODE((store.path / "records").stat().st_mode) == 0o700
    store.record_event("created")
    for path in [
        store.path / "head.json",
        store.path / "events.jsonl",
        *(store.path / "records").iterdir(),
    ]:
        assert stat.S_IMODE(path.stat().st_mode) == 0o600, path


def test_full_sync_uses_the_full_flush_and_falls_back_to_fsync(monkeypatch):
    synced = []
    monkeypatch.setattr(state_module.os, "fsync", lambda fd: synced.append(("fsync", fd)))
    monkeypatch.setattr(state_module.fcntl, "F_FULLFSYNC", 51, raising=False)

    def refuse(fd, command):
        raise OSError(errno.ENOTSUP, "volume refuses full sync")

    monkeypatch.setattr(state_module.fcntl, "fcntl", refuse)
    state_module.full_sync(7)
    assert synced == [("fsync", 7)]

    synced.clear()
    monkeypatch.setattr(state_module.fcntl, "fcntl", lambda fd, command: 0)
    state_module.full_sync(8)
    assert synced == []  # the full flush succeeded, so fsync is not needed

    def broken(fd, command):
        raise OSError(errno.EIO, "I/O error")

    monkeypatch.setattr(state_module.fcntl, "fcntl", broken)
    with pytest.raises(OSError):
        state_module.full_sync(9)
    assert synced == []


def test_create_builds_under_a_staging_name_and_leaves_none_behind(state):
    Store.create(state, audit())
    assert [path.name for path in (state / "audits").iterdir()] == ["aud-1"]


def test_a_failed_create_leaves_no_audit_directory(state, monkeypatch):
    def fail(self, target):
        raise OSError("rename refused")

    monkeypatch.setattr(Path, "rename", fail)
    with pytest.raises(OSError):
        Store.create(state, audit())
    monkeypatch.undo()
    assert list((state / "audits").iterdir()) == []
    assert list_audits(state) == []


def test_create_refuses_an_existing_audit(state):
    Store.create(state, audit())
    with pytest.raises(FileExistsError):
        Store.create(state, audit())


def test_delete_removes_the_audit_and_a_half_removed_one_is_never_listed(state):
    Store.create(state, audit(id="aud-a"))
    Store.create(state, audit(id="aud-b")).delete()
    assert list_audits(state) == ["aud-a"]
    assert [path.name for path in (state / "audits").iterdir()] == ["aud-a"]

    # A removal that stopped after its rename leaves a hidden directory, which the listing skips.
    hidden = state / "audits" / ".delete-0123456789abcdef"
    hidden.mkdir(mode=0o700)
    (hidden / "head.json").write_text("{}")
    assert list_audits(state) == ["aud-a"]


def test_open_refuses_a_missing_or_invalid_audit(state):
    with pytest.raises(FileNotFoundError):
        Store.open(state, "aud-9")
    with pytest.raises(ValueError):
        Store.open(state, "../escape")


def test_list_audits_returns_only_audits_with_a_head(state):
    assert list_audits(state) == []
    Store.create(state, audit(id="aud-b"))
    Store.create(state, audit(id="aud-a"))
    (state / "audits" / "stray").mkdir(mode=0o700)
    assert list_audits(state) == ["aud-a", "aud-b"]


def test_events_are_appended_in_order(store):
    digest = store.put(claim())
    store.record_event("draft", digest, note="first")
    store.record_event("approve", note="second")
    events = store.events()
    assert [event.kind for event in events] == ["created", "draft", "approve"]
    assert events[1].record == digest
    assert events[2].note == "second"


# A10: a torn final event line is ignored, and the next event starts on its own line.


def test_a_torn_final_event_line_is_ignored(store):
    with (store.path / "events.jsonl").open("ab") as stream:
        stream.write(b'{"at":')
    assert [event.kind for event in store.events()] == ["created"]


def test_recording_an_event_after_a_torn_line_cuts_the_line_off(store):
    with (store.path / "events.jsonl").open("ab") as stream:
        stream.write(b'{"at":')
    store.record_event("draft", note="after the tear")
    assert [event.kind for event in store.events()] == ["created", "draft"]


def test_a_torn_line_before_the_last_is_reported(store):
    path = store.path / "events.jsonl"
    path.write_bytes(b"garbage\n" + path.read_bytes())
    with pytest.raises(ValueError):
        store.events()


def test_a_rewritten_event_line_is_reported(store):
    store.record_event("draft")
    path = store.path / "events.jsonl"
    path.write_bytes(path.read_bytes().replace(b'"note":""', b'"note": ""', 1))
    with pytest.raises(ValueError, match="not canonical"):
        store.events()


def test_mark_stale_walks_downstream_from_a_claim(store, chain):
    fresh = store.mark_stale(chain["c1"])
    assert fresh == {chain["obl"], chain["chk"], chain["run"], chain["fnd"]}
    assert store.stale() == fresh
    assert chain["c1"] not in store.stale()
    assert chain["c2"] not in store.stale()


def test_mark_stale_does_not_reach_upstream_or_unrelated_records(store, chain):
    assert store.mark_stale(chain["obl"]) == {chain["chk"], chain["run"], chain["fnd"]}
    assert chain["c1"] not in store.stale()
    assert chain["c2"] not in store.stale()


def test_mark_stale_returns_only_newly_stale_digests(store, chain):
    store.mark_stale(chain["c1"])
    assert store.mark_stale(chain["c1"]) == set()
    assert store.mark_stale(chain["obl"]) == set()


def test_mark_stale_on_a_leaf_marks_nothing(store, chain):
    assert store.mark_stale(chain["fnd"]) == set()
    assert store.stale() == frozenset()


def test_mark_stale_leaves_records_pinned(store, chain):
    store.mark_stale(chain["c1"])
    assert store.get(chain["fnd"], Finding).runs == [chain["run"]]
    assert store.put(store.get(chain["fnd"], Finding)) == chain["fnd"]


def test_mark_stale_refuses_an_unknown_digest(store):
    with pytest.raises(FileNotFoundError):
        store.mark_stale("0" * 64)


def test_stale_index_persists_across_store_instances(store, chain):
    fresh = store.mark_stale(chain["obl"])
    assert Store(store.path).stale() == fresh


def test_a_report_with_no_gaps_or_findings_still_validates_its_depends(store, chain):
    cas_digest = store.put(cas(claims=[chain["c1"]]))
    fas_digest = store.put(fas(cas=cas_digest, obligations=[chain["obl"]]))
    draft = store.put(report(cas=cas_digest, fas=fas_digest, depends=[cas_digest, fas_digest]))
    assert isinstance(store.get(draft, Report), Report)


def test_a_complete_final_event_that_lost_its_newline_is_kept_and_terminated(store):
    store.record_event("step", note="first")
    store.record_event("step", note="second")
    journal = store.path / "events.jsonl"
    journal.write_bytes(
        journal.read_bytes().rstrip(b"\n")
    )  # the last write completed but lost its newline

    assert [event.note for event in store.events() if event.kind == "step"] == ["first", "second"]
    assert store.torn_tail() is False

    store.record_event("step", note="third")
    assert [event.note for event in store.events() if event.kind == "step"] == [
        "first",
        "second",
        "third",
    ]


def test_a_torn_final_event_is_ignored_and_cut_off_by_the_next_event(store):
    store.record_event("step", note="first")
    journal = store.path / "events.jsonl"
    with journal.open("ab") as handle:
        handle.write(b'{"at": "2026-12-11T12:00:0')  # an interrupted write

    assert [event.note for event in store.events() if event.kind == "step"] == ["first"]
    assert store.torn_tail() is True

    store.record_event("step", note="next")
    assert [event.note for event in store.events() if event.kind == "step"] == ["first", "next"]
    assert store.torn_tail() is False


def test_later_events_on_one_store_do_not_reread_the_journal(store, monkeypatch):
    parse = store_module._parse_events
    parsed = []

    def counted(data):
        parsed.append(data)
        return parse(data)

    monkeypatch.setattr(store_module, "_parse_events", counted)
    for note in ["one", "two", "three", "four"]:
        store.record_event("step", note=note)
    # The first append reads and repairs the journal; the rest append and sync.
    assert len(parsed) == 1
    assert [event.note for event in store.events() if event.kind == "step"] == [
        "one",
        "two",
        "three",
        "four",
    ]


def test_a_torn_tail_is_cut_off_by_the_first_append_of_a_new_store(store):
    store.record_event("step", note="first")
    journal = store.path / "events.jsonl"
    with journal.open("ab") as handle:
        handle.write(b'{"at": "2026-12-11T12:00:0')
    Store(store.path).record_event("step", note="next")
    assert b'"at": "2026-12-11T12:00:0' not in journal.read_bytes()
    assert [event.note for event in store.events() if event.kind == "step"] == ["first", "next"]


def test_an_event_another_store_appends_is_kept_in_order(store):
    store.record_event("step", note="first")
    Store(store.path).record_event("step", note="other")
    store.record_event("step", note="last")
    assert [event.note for event in store.events() if event.kind == "step"] == [
        "first",
        "other",
        "last",
    ]


def test_dependents_reads_a_record_again_only_when_it_is_new_or_changed(store, chain, monkeypatch):
    reads = []
    read = Store._read

    def counted(self, record_digest):
        reads.append(record_digest)
        return read(self, record_digest)

    monkeypatch.setattr(Store, "_read", counted)
    first = store.dependents()
    assert len(reads) == len(list((store.path / "records").glob("*.json")))

    reads.clear()
    assert store.dependents() == first
    assert reads == []

    added = store.put(claim(id="c3", text="New."))
    assert store.dependents() == first
    assert reads == [added]

    reads.clear()
    os.utime(store.path / "records" / f"{chain['c1']}.json", ns=(1, 1))
    assert store.dependents() == first
    assert reads == [chain["c1"]]

    # Same size and same mtime, changed content: the ctime and inode still differ, so the record is read and rejected.
    path = store.path / "records" / f"{chain['c1']}.json"
    data = path.read_bytes()
    changed = data.replace(b'"c1"', b'"c9"', 1)
    assert len(changed) == len(data) and changed != data
    path.write_bytes(changed)
    os.utime(path, ns=(1, 1))
    with pytest.raises(ValueError, match="does not match its digest"):
        store.dependents()


def test_a_mutation_is_compared_with_a_healthy_control_and_its_outcomes_name_stored_checks(
    store, chain
):
    failing = store.put(
        MutationControl(
            revision="a" * 40,
            image="sha256:abc",
            outcomes=[CheckOutcome(check=chain["chk"], outcome=RunOutcome.FAILED)],
            depends=[chain["chk"]],
        )
    )
    mutation = {
        "operator": MutationOperator.COMPARISON,
        "path": "src/queue.py",
        "line": 1,
        "column": 1,
        "original": "<",
        "mutated": "<=",
        "outcomes": [],
        "detection": Detection.UNDETECTED,
        "depends": [failing],
    }
    with pytest.raises(ValueError, match="healthy control"):
        store.put(MutationRun(control=failing, **mutation))
    with pytest.raises(ValueError, match="not a stored Check"):
        store.put(
            MutationControl(
                revision="a" * 40,
                image="sha256:abc",
                outcomes=[CheckOutcome(check=chain["obl"], outcome=RunOutcome.PASSED)],
                depends=[chain["obl"]],
            )
        )
    healthy = store.put(
        MutationControl(
            revision="a" * 40,
            image="sha256:abc",
            outcomes=[CheckOutcome(check=chain["chk"], outcome=RunOutcome.PASSED)],
            depends=[chain["chk"]],
        )
    )
    store.put(MutationRun(control=healthy, **{**mutation, "depends": [healthy]}))


def test_a_relation_run_has_the_pairs_its_check_names(store, chain):
    def call(step, receiver, observation, arg):
        expect = {
            "observation": observation,
            "obligations": ["o1@1"],
            "outcome": {"kind": "returns", "value": None},
        }
        return {
            "op": "call",
            "id": step,
            "receiver": receiver,
            "method": "put",
            "args": [arg],
            "expect": expect,
        }

    def execution(prefix, args):
        construct = {
            "op": "construct",
            "id": f"{prefix}mk",
            "target": "queue.Queue",
            "args": [],
            "expect": {
                "observation": f"{prefix}mk.o",
                "obligations": [],
                "outcome": {"kind": "returns", "value": None},
            },
        }
        calls = [call(f"{prefix}{arg}", f"{prefix}mk", f"{prefix}{arg}.o", arg) for arg in args]
        return [construct, *calls]

    relation = store.put(
        check(
            id="rel",
            kind="relation",
            depends=[chain["obl"]],
            body={
                "entry_point": "queue.Queue",
                "premise": "a put leaves the queue as it was",
                "premise_sources": [{"path": "src/queue.py"}],
                "left": execution("", [1]),
                "right": execution("r", [1, 2]),
                "equal": [{"left": "1.o", "right": "r1.o"}],
            },
        )
    )
    with pytest.raises(ValueError, match="pairs its check names"):
        store.put(
            run(
                check=relation,
                outcome="error",
                observations=[],
                unattempted=[],
                pairs=[{"left": "1.o", "right": "r9.o"}],
            )
        )
    store.put(
        run(
            check=relation,
            outcome="error",
            observations=[],
            unattempted=[],
            pairs=[{"left": "1.o", "right": "r1.o"}],
        )
    )


def test_guidance_is_only_for_a_corroborated_contradiction(store, chain):
    candidate = store.put(
        finding(id="f2", state="candidate", reproduction=chain["run"], runs=[chain["run"]])
    )
    with pytest.raises(ValueError, match="corroborated contradiction"):
        store.put(
            Guidance(
                finding=candidate,
                obligation=chain["obl"],
                witness=chain["run"],
                proposal="Raise QueueFull when the queue is full.",
                depends=[candidate, chain["obl"], chain["run"]],
            )
        )
