import hashlib
import stat
from pathlib import Path

import pytest
from builders import FAKE_DIGEST, audit, cas, check, claim, finding, obligation, run

from hypertrial.audit.records import Audit, Claim, Finding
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


def test_put_refuses_a_dependency_that_is_not_stored(store):
    with pytest.raises(ValueError, match="unknown digest"):
        store.put(obligation(depends=[FAKE_DIGEST]))


def test_head_names_the_audit_and_moves_pointers_independently(store):
    head = store.head()
    assert store.get(head.audit, Audit) == audit()
    cas_digest = store.put(cas())
    moved = store.set_head(cas=cas_digest)
    assert moved.audit == head.audit
    assert moved.cas == cas_digest
    assert moved.fas is None and moved.report is None


def test_head_refuses_a_pointer_to_a_record_of_another_kind(store):
    with pytest.raises(ValueError):
        store.set_head(cas=store.put(claim()))


def test_head_refuses_an_unknown_record(store):
    with pytest.raises(FileNotFoundError):
        store.set_head(report="0" * 64)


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


def test_create_refuses_an_existing_audit(state):
    Store.create(state, audit())
    with pytest.raises(FileExistsError):
        Store.create(state, audit())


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


def test_a_torn_event_line_is_reported(store):
    with (store.path / "events.jsonl").open("ab") as stream:
        stream.write(b'{"at":')
    with pytest.raises(ValueError, match="partial line"):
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
