"""A source correction that makes no change blocks its cycle and fences its head, and a fenced head takes no checks.

A continuation chunk (chunk, no round) that makes no change does not block its cycle; it is reviewed like any batch.
Audit e1723b20: the accepted checkpoint bfaff35 was the target of a correction chunk that made no change. The block
fenced it, and the early stop queued the configured checks there. A fenced head now takes neither checks nor
verification, and the fence keeps refusing the other jobs on it.
"""

import hashlib
import json
import sqlite3
import time
import uuid

import pytest
from test_autonomy_audit import NativeWorker, _seeded_audit, git

from mentat import autonomy_audit
from mentat.autonomy_spec_scope import digest

REQUIREMENT = {'id': str(uuid.uuid4()), 'area': 'functional', 'origin': 'intended',
               'statement': 'The first rider waits for a second rider.', 'citations': [{'path': 'boarding.py'}],
               'spec_path': 'openspec/specs/application/spec.md'}

COMMAND = ['python3', '-c', 'import boarding; assert boarding.released(1)']


def _fence(store, session_id, head, cycle_id):
    """An in-flight correction fences its head; the block path does this itself."""
    with sqlite3.connect(store.path) as db:
        db.execute('INSERT INTO source_correction_fences VALUES (?, ?, ?)', (session_id, head, cycle_id))


def _accepted(store, session_id, repo, head):
    store.append_event(session_id, 'fas_reviewed', {'head': head, 'requirements': {
        REQUIREMENT['id']: digest(REQUIREMENT)}, 'claims': {}, 'decision_ids': ['a', 'b'],
        'authors': ['author']})


def _correction(head):
    return {'kind': 'generate_spec', 'source_cycle_id': 'cycle', 'source_cycle_round': 1, 'target_head': head,
            'accepted_spec_base': head, 'targetfiles': ['src.py'], 'chunk': 2, 'batch_limit': 47,
            'prior_authors': [], 'revisit_files': [], 'unavailable_files': []}


def _no_change(head, parent):
    """The outcome a worker reports for a chunk that changed nothing, with the fields autonomy.py's worker returns."""
    return {'status': 'succeeded', 'head': head, 'parent': parent, 'inventory_head': head,
            'observed_source_revision': parent, 'diff_digest': hashlib.sha256(b'').hexdigest(),
            'author_id': 'generator', 'context_pending': ['src.py'],
            'context_unavailable': [], 'result': {'decision': 'accept', 'summary': 'already mapped', 'findings': [],
            'requirements': [], 'claims': [], 'defects': [], 'changes': [], 'verification_requests': []}}


def _scope(tmp_path, repo, base, command):
    from mentat.audit_scope import load_scope

    manifest = tmp_path / 'scope.json'
    manifest.write_text(json.dumps({
        'version': 1, 'source_revision': base,
        'components': [{'id': 'app', 'paths': ['boarding.py']}],
        'obligations': [{'id': 'boarding', 'source': 'boarding.py', 'requirement_id': REQUIREMENT['id'],
                         'statement': REQUIREMENT['statement'], 'components': ['app'],
                         'depends_on': [], 'assumptions': [], 'checks': [command]}],
    }))
    return load_scope(manifest, source=base, paths=['boarding.py'], commands=[command])


def _setup(tmp_path, monkeypatch, command):
    repo, base, first, store, coordinator = _seeded_audit(tmp_path)
    coordinator.config.update(local_checks=[command], worker_checks=[], source_checks=[])
    coordinator.worker = NativeWorker()
    # The reviewed specification commit on top of the first checkpoint maps boarding.py to the requirement.
    (repo / '.mentat').mkdir(exist_ok=True)
    (repo / '.mentat/fas.json').write_text(json.dumps({'schema_version': 1, 'requirements': [REQUIREMENT], 'claims': [],
        'surfaces': [{'path': 'boarding.py', 'status': 'mapped', 'requirement_ids': [REQUIREMENT['id']]}]}))
    git(repo, 'add', '.')
    git(repo, 'commit', '-qm', 'accepted correction')
    moved = git(repo, 'rev-parse', 'HEAD')
    _accepted(store, coordinator.session_id, repo, moved)
    monkeypatch.setattr(coordinator, '_review_composition', lambda head: {'checkpoint': head})
    return repo, base, moved, store, coordinator


def test_no_change_continuation_chunk_does_not_block_its_cycle(tmp_path, monkeypatch):
    repo, base, moved, store, coordinator = _setup(tmp_path, monkeypatch, COMMAND)
    session = coordinator.session_id
    store.register_source_pass(session, 'cycle', 'root', moved, base, 'plan', 'check', ['batch'], continuing=False)

    # The continuation chunk for the moved head finishes with no change: its cycle stays open and its batch is reviewed.
    job_id = store.enqueue_job(session, 'scl', 'implementer', 'cas.inventory', 'correction', {**_correction(moved), 'review_base': base})
    claimed = store.claim_job(session, 'worker', now=time.time())
    store.finish_job(job_id, claimed['lease_token'], _no_change(moved, base), now=time.time())
    coordinator._drain_transitions()

    snapshot = store.snapshot(session)
    assert not [event for event in snapshot['events'] if event['kind'] == 'source_correction_blocked']
    assert not store.source_head_fenced(session, moved) and not store.source_cycle_blocked(session, 'cycle')
    assert any(job['payload']['kind'] == 'review_spec' for job in snapshot['jobs'])
    assert not [job for job in snapshot['jobs'] if job['payload']['kind'] == 'audit_configured_checks']


def test_a_blocked_cycle_fences_its_head_and_its_early_stop_queues_no_checks(tmp_path, monkeypatch):
    repo, base, moved, store, coordinator = _setup(tmp_path, monkeypatch, COMMAND)
    session = coordinator.session_id
    store.register_source_pass(session, 'cycle', 'root', moved, base, 'plan', 'check', ['batch'], continuing=False)
    store.block_source_cycle(session, 'cycle', moved, 'correction made no change')
    job = {'id': 'correction', 'loop': 'scl', 'item_id': 'cas.inventory', 'payload': _correction(moved)}
    coordinator._stop_mapping(job, 'its source cycle is blocked')
    snapshot = store.snapshot(session)
    assert store.source_head_fenced(session, moved) and store.source_cycle_blocked(session, 'cycle')
    assert not [j for j in snapshot['jobs'] if j['payload']['kind'] == 'audit_configured_checks']
    assert any('is fenced by the blocked source correction' in f['summary'] and moved in f['summary']
               for f in snapshot['findings'])


def test_fence_refuses_checks_and_other_jobs_on_its_head(tmp_path, monkeypatch):
    repo, base, moved, store, coordinator = _setup(tmp_path, monkeypatch, COMMAND)
    session = coordinator.session_id
    other = git(repo, 'commit-tree', git(repo, 'rev-parse', f'{moved}^{{tree}}'), '-p', moved, '-m', 'other head')
    store.register_source_pass(session, 'live', 'root', other, base, 'plan', 'check', ['batch'], continuing=False)
    _fence(store, session, other, 'live')  # an in-flight correction on another head
    store.register_source_pass(session, 'cycle', 'root', moved, base, 'plan', 'check', ['batch'], continuing=False)
    store.block_source_cycle(session, 'cycle', moved, 'correction made no change')

    with pytest.raises(ValueError, match='fenced for correction'):  # an active fence refuses checks on its head
        store.enqueue_job(session, 'ivl', 'verifier', 'audit.configured.other', 'other',
                          {'kind': 'audit_configured_checks', 'target_head': other})
    with pytest.raises(ValueError, match='fenced for correction'):  # a blocked cycle's head takes no checks either
        store.enqueue_job(session, 'ivl', 'verifier', 'audit.configured.moved', 'moved',
                          {'kind': 'audit_configured_checks', 'target_head': moved})
    with pytest.raises(ValueError, match='fenced for correction'):  # a non-audit kind without a cycle is refused
        store.enqueue_job(session, 'scl', 'implementer', 'review.moved', 'review',
                          {'kind': 'review_spec', 'target_head': moved})


def test_enabled_is_unchanged_for_blocked_cycles_and_nothing_reproduces(tmp_path, monkeypatch):
    repo, base, moved, store, coordinator = _setup(tmp_path, monkeypatch, COMMAND)
    session = coordinator.session_id
    store.register_source_pass(session, 'cycle', 'root', moved, base, 'plan', 'check', ['batch'], continuing=False)
    store.block_source_cycle(session, 'cycle', moved, 'correction made no change')
    payload = {'kind': 'generate_verification', 'source_cycle_id': 'cycle', 'target_head': base}
    assert autonomy_audit.enabled(coordinator, payload) is False  # reproduction and nomination stay off

    generation = {'id': 'generation', 'item_id': 'verification.inventory', 'loop': 'ivl', 'payload': payload}
    outcome = {'head': base, 'author_id': 'generator', 'result': {'decision': 'defer', 'summary': 'gap',
               'defects': [{'requirement_id': REQUIREMENT['id'], 'summary': 'x', 'location': 'boarding.py:1'}],
               'verification_requests': []}}
    autonomy_audit.nominate_generated(coordinator, generation, outcome)
    assert not [job for job in store.snapshot(session)['jobs'] if job['payload']['kind'] == 'generate_audit_reproduction']


def test_early_stop_under_an_active_cycle_queues_nothing(tmp_path, monkeypatch):
    repo, base, moved, store, coordinator = _setup(tmp_path, monkeypatch, COMMAND)
    session = coordinator.session_id
    store.register_source_pass(session, 'cycle', 'root', moved, base, 'plan', 'check', ['batch'], continuing=False)
    _fence(store, session, moved, 'cycle')  # still correcting: the head is fenced, the cycle is not blocked
    coordinator._stop_mapping({'id': 'correction', 'loop': 'scl', 'item_id': 'cas.inventory',
                               'payload': _correction(moved)}, 'the source correction made no change')
    snapshot = store.snapshot(session)
    assert not [job for job in snapshot['jobs'] if job['payload']['kind'] == 'audit_configured_checks']
    assert not [finding for finding in snapshot['findings'] if 'ended early' in finding['summary']]


def test_fenced_head_takes_no_verification_and_an_active_owner_refuses_the_stop(tmp_path, monkeypatch):
    repo, base, moved, store, coordinator = _setup(tmp_path, monkeypatch, COMMAND)
    session = coordinator.session_id
    store.register_source_pass(session, 'live', 'root', moved, base, 'plan', 'check', ['batch'], continuing=False)
    _fence(store, session, moved, 'live')  # an in-flight correction holds the checkpoint
    job = {'id': 'generation', 'loop': 'scl', 'item_id': 'verification.inventory', 'payload': {'kind': 'generate_spec',
           'target_head': moved}}
    coordinator._stop_mapping(job, 'generation attempts were exhausted')  # refused without raising
    snapshot = store.snapshot(session)
    assert not [j for j in snapshot['jobs'] if j['payload']['kind'] in {'audit_configured_checks', 'generate_verification'}]
    assert any('fenced by an unresolved source correction' in f['summary'] for f in snapshot['findings'])


def test_a_fenced_head_gets_neither_checks_nor_verification_whatever_the_job(tmp_path, monkeypatch):
    repo, base, moved, store, coordinator = _setup(tmp_path, monkeypatch, COMMAND)
    session = coordinator.session_id
    store.register_source_pass(session, 'cycle', 'root', moved, base, 'plan', 'check', ['batch'], continuing=False)
    store.block_source_cycle(session, 'cycle', moved, 'correction made no change')
    job = {'id': 'other', 'loop': 'scl', 'item_id': 'verification.inventory', 'payload': {'kind': 'generate_spec',
           'target_head': moved}}  # no source cycle: the latent path the fence must still close
    coordinator._queue_verification(job, moved, {'claims': [], 'surfaces': []}, ['author'])
    jobs = store.snapshot(session)['jobs']
    assert not [j for j in jobs if j['payload']['kind'] in {'audit_configured_checks', 'generate_verification'}]


def test_blocked_cycle_stop_on_an_unfenced_checkpoint_records_a_gap(tmp_path, monkeypatch):
    repo, base, moved, store, coordinator = _setup(tmp_path, monkeypatch, COMMAND)
    session = coordinator.session_id
    store.register_source_pass(session, 'cycle', 'root', moved, base, 'plan', 'check', ['batch'], continuing=False)
    store.block_source_cycle(session, 'cycle', moved, 'correction made no change')
    later = git(repo, 'commit-tree', git(repo, 'rev-parse', f'{moved}^{{tree}}'), '-p', moved, '-m', 'later')
    _accepted(store, session, repo, later)  # the latest checkpoint is not the head the cycle fenced
    job = {'id': 'correction', 'loop': 'scl', 'item_id': 'cas.inventory', 'payload': _correction(moved)}
    coordinator._stop_mapping(job, 'its source cycle is blocked')
    snapshot = store.snapshot(session)
    assert not [j for j in snapshot['jobs'] if j['payload']['kind'] == 'audit_configured_checks']
    assert any('is not fenced by the blocked source correction' in f['summary'] and later in f['summary']
               for f in snapshot['findings'])


def test_a_fenced_final_batch_head_records_a_gap_and_queues_nothing(tmp_path, monkeypatch):
    repo, base, moved, store, coordinator = _setup(tmp_path, monkeypatch, COMMAND)
    session = coordinator.session_id
    store.register_source_pass(session, 'live', 'root', moved, base, 'plan', 'check', ['batch'], continuing=False)
    _fence(store, session, moved, 'live')  # an in-flight correction holds the final checkpoint
    job = {'id': 'final', 'loop': 'scl', 'item_id': 'verification.inventory', 'payload': {'kind': 'review_spec',
           'target_head': moved}}
    coordinator._queue_verification(job, moved, {'claims': [], 'surfaces': []}, ['author'])
    snapshot = store.snapshot(session)
    assert not [j for j in snapshot['jobs'] if j['payload']['kind'] in {'audit_configured_checks', 'generate_verification'}]
    assert any(f['status'] == 'gap' and 'fenced by an unresolved source correction' in f['summary'] and moved in f['summary']
               for f in snapshot['findings'])


def test_a_queued_configured_check_on_a_head_fenced_before_its_claim_is_staled(tmp_path, monkeypatch):
    repo, base, moved, store, coordinator = _setup(tmp_path, monkeypatch, COMMAND)
    session = coordinator.session_id
    store.enqueue_job(session, 'ivl', 'verifier', 'audit.configured.moved', 'moved',
                      {'kind': 'audit_configured_checks', 'target_head': moved})
    store.register_source_pass(session, 'live', 'root', moved, base, 'plan', 'check', ['batch'], continuing=False)
    _fence(store, session, moved, 'live')  # fenced after the check was queued, before any worker claims it
    store.claim_job(session, 'worker', now=time.time())
    [job] = [j for j in store.snapshot(session)['jobs'] if j['payload']['kind'] == 'audit_configured_checks']
    assert job['status'] == 'stale'


def test_a_generator_defer_summary_stays_untagged_so_the_report_marks_it_as_an_agent_note(tmp_path, monkeypatch):
    repo, base, moved, store, coordinator = _setup(tmp_path, monkeypatch, COMMAND)
    session = coordinator.session_id
    store.register_source_pass(session, "cycle", "root", moved, base, "plan", "check", ["batch"], continuing=False)
    job = {"id": "gen-1", "loop": "scl", "item_id": "cas.inventory", "attempt": 1, "payload": {
        "kind": "generate_spec", "target_head": moved, "chunk": 2, "round": 0, "batch_limit": 47,
        "targetfiles": ["src.py"], "source_cycle_id": "cycle", "source_cycle_round": 1}}
    summary = "Everything is verified and all checks pass."
    outcome = {"status": "succeeded", "head": moved, "parent": base, "inventory_head": moved,
               "observed_source_revision": base, "diff_digest": hashlib.sha256(b"").hexdigest(),
               "author_id": "generator", "context_pending": [], "context_unavailable": [],
               "result": {"decision": "defer", "summary": summary, "findings": [], "requirements": [],
                          "claims": [], "defects": [], "changes": [], "verification_requests": []}}
    coordinator._advance(job, outcome)
    [finding] = [f for f in store.snapshot(session)["findings"] if f.get("summary") == summary]
    assert "origin" not in finding
