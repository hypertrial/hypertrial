import hashlib
import json
import sqlite3
import subprocess
import sys
import tempfile
import time
import uuid
from pathlib import Path

import pytest
from fakes import pinned, stored_policy

from mentat.autonomy import AREAS, Coordinator, default_config
from mentat.autonomy_audit_runtime import TEST_PATH
from mentat.autonomy_state import Store


def git(repo, *args):
    return subprocess.check_output(['git', '-C', str(repo), *args], text=True).strip()


class NoRemote:
    def cancel_all(self):
        pass

    def diagnostics(self):
        return {'status': 'ready'}

    def publish(self, *args, **kwargs):
        raise AssertionError('read-only audit attempted publication')

    def merge(self, *args, **kwargs):
        raise AssertionError('read-only audit attempted merge')


class NativeWorker(NoRemote):
    def __init__(self):
        self.calls = []
        self.replays = []

    def reproduce(self, repo, revision, evidence, *, timeout_seconds):
        self.replays.append((revision, evidence))
        source = subprocess.check_output(["git", "-C", str(repo), "show", f"{revision}:boarding.py"])
        inputs = evidence["counterexample"]
        namespace = {}
        exec(compile(source, "boarding.py", "exec"), namespace)
        observed = namespace["released"](**inputs)
        return {"status": "passed", "revision": revision, "evidence_id": evidence["id"],
                "source_sha256": hashlib.sha256(source).hexdigest(), "inputs": inputs,
                "precondition": inputs["count"] == 1, "postcondition": observed is False,
                "violated": observed is not False, "method": "protected-runtime-reproduction",
                "tools": {"harness": "test"}}

    def run(self, repo, revision, argv, *, timeout_seconds):
        self.calls.append((revision, argv))
        with tempfile.TemporaryDirectory() as directory:
            archive = subprocess.check_output(['git', '-C', str(repo), 'archive', revision])
            subprocess.run(['tar', '-xf', '-', '-C', directory], input=archive, check=True)
            if argv[:3] == ['python3', '-I', '-c']:
                result = subprocess.run([sys.executable, *argv[1:]], cwd=directory,
                                        capture_output=True, text=True, timeout=timeout_seconds)
            else:
                result = subprocess.run(argv, cwd=directory, capture_output=True, text=True,
                                        timeout=timeout_seconds)
        return {'status': 'succeeded', 'revision': revision, 'returncode': result.returncode,
                'stdout': result.stdout, 'stderr': result.stderr, 'tools': {'python': 'test'}}


class AuditAgent(NoRemote):
    def __init__(self, mode):
        self.mode = mode
        self.calls = []
        self.requirement_id = str(uuid.uuid4())

    def run(self, repo, job, output, *, timeout_seconds):
        payload = job['payload']
        kind = payload['kind']
        self.calls.append((kind, payload))
        result = {'decision': 'accept', 'summary': 'independently reviewed', 'findings': [],
                  'requirements': [], 'claims': [], 'defects': [], 'changes': [],
                  'verification_requests': []}
        if kind == 'generate_spec':
            spec = repo / 'openspec/specs/application/spec.md'
            spec.parent.mkdir(parents=True, exist_ok=True)
            requirements = [
                {'id': self.requirement_id if index == 0 else str(uuid.uuid4()), 'area': area,
                 'origin': 'inferred' if self.mode == 'inferred' else 'observed', 'statement': 'The first rider waits for a second rider.',
                 'citations': ['boarding.py'], 'spec_path': 'openspec/specs/application/spec.md'}
                for index, area in enumerate(AREAS)
            ]
            spec.write_text('\n'.join(r['id'] + ' ' + r['statement'] for r in requirements))
            surfaces = [{'path': s['path'], 'status': 'gap', 'requirement_ids': []}
                        for s in payload['surfaces']]
            (repo / '.mentat').mkdir(exist_ok=True)
            (repo / '.mentat/fas.json').write_text(json.dumps({'schema_version': 1,
                'requirements': requirements, 'claims': [], 'surfaces': surfaces}))
        elif kind == 'generate_verification':
            result['verification_requests'] = [{'argv': ['python3', '-m', 'unittest', 'discover'],
                                                'claim_ids': [], 'method': 'test'}]
        elif kind == 'review_verification':
            result.update(decision='defer', summary='First rider is incorrectly released',
                defects=[{'id': 'nomination', 'requirement_id': self.requirement_id,
                          'evidence_id': '', 'location': 'boarding.py:2',
                          'summary': 'One rider should wait, but is released.'}],
                verification_requests=[{'argv': ['never-run-reviewer-command'], 'claim_ids': [],
                                        'method': 'test'}])
        elif kind == 'generate_audit_reproduction':
            assert self.requirement_id in {r['id'] for r in payload['approved_requirements']}
            if self.mode == 'source':
                result['summary'] = json.dumps({'kind': 'source', 'requirement_id': self.requirement_id,
                    'contract': {'path': 'boarding.py', 'function': 'released', 'inputs': {'count': 'int'},
                                 'requires': 'count == 1', 'ensures': 'result == False'}})
                return {'status': 'succeeded', 'session_id': job['id'], 'result': result}
            result['summary'] = json.dumps({'kind': 'native', 'framework': 'unittest',
                'case': 'TestBoarding.test_first_waits', 'requirement_id': self.requirement_id})
            result['changes'] = [{'path': TEST_PATH, 'operation': 'write', 'content': (
                'import unittest\nfrom boarding import released\n'
                'class TestBoarding(unittest.TestCase):\n'
                '    def test_first_waits(self):\n        self.assertFalse(released(1))\n')}]
        elif kind == 'review_audit_reproduction' and self.mode == 'stale':
            if not getattr(self, 'fenced', False):
                self.fenced = True
                session = self.store.snapshot()['session']
                self.store.append_event(session['id'], 'fas_reviewed', {'head': session['base']})
        elif kind == 'review_audit_reproduction' and self.mode == 'rejected':
            result.update(decision='defer', summary='Expected behavior is unclear')
        elif kind == 'review_audit_defect':
            evidence = payload['evidence']
            assert evidence['status'] == 'violation'
            result['defects'] = [{'id': 'confirmed', 'requirement_id': payload['requirement']['id'],
                'evidence_id': evidence['id'], 'location': 'boarding.py:2',
                'summary': 'Expected the first rider to wait; the implementation releases them.'}]
        elif kind == 'investigate_defect':
            raise AssertionError('read-only audit attempted repair')
        return {'status': 'succeeded', 'session_id': job['id'], 'result': result}


@pytest.mark.parametrize('mode', ['native', 'source', 'rejected', 'inferred', 'native_pass', 'stale'])
def test_deferred_verification_reproduces_once_without_repair_or_publication(tmp_path, monkeypatch, mode):
    repo = tmp_path / 'repo'
    repo.mkdir()
    git(repo, 'init', '-q')
    git(repo, 'config', 'user.name', 'Test')
    git(repo, 'config', 'user.email', 'test@example.com')
    (repo / 'boarding.py').write_text('def released(count):\n    return count >= ' +
                                    ('2' if mode == 'native_pass' else '1') + '\n')
    (repo / 'test_existing.py').write_text('import unittest\nclass TestExisting(unittest.TestCase):\n'
        '    def test_two_riders(self):\n        self.assertTrue(__import__("boarding").released(2))\n')
    (repo / '.mentat').mkdir()
    (repo / '.mentat/workspace.json').write_text(json.dumps(pinned(default_config(repo))))
    git(repo, 'add', '.')
    git(repo, 'commit', '-qm', 'source only')
    base = git(repo, 'rev-parse', 'HEAD')
    store = Store(tmp_path / 'state/state.db')
    identity = {'base': base, 'request_id': 'audit', 'repair_paths': ()}
    policy = {'schema_version': 4, 'repo': str(repo.resolve()), 'mandatory_local_checks': [],
              'mandatory_worker_checks': [], 'mandatory_source_checks': [], 'model': 'gpt-6.1-terra',
              'reasoning_effort': 'high', 'auto_merge': False, 'session_seconds': 3600,
              'concurrency': 3, 'max_attempts': 3, 'review_rounds': 5, 'local_trial': identity}
    (store.path.parent / 'policy.json').write_text(json.dumps(stored_policy(policy)))
    from mentat import source_verify

    frontend = hashlib.sha256(Path(source_verify.__file__).read_bytes()).hexdigest()
    monkeypatch.setattr('mentat.autonomy.current_tool_identity', lambda: {'frontend_sha256': frontend})
    agent, worker = AuditAgent(mode), NativeWorker()
    agent.store = store
    coordinator = Coordinator(repo, store, agent, worker, NoRemote(), local_trial=identity)
    snapshot = coordinator.run()
    kinds = [kind for kind, _ in agent.calls]
    assert kinds.count('review_spec') == 2, snapshot
    assert kinds.count('review_verification') == 2, snapshot
    if mode == 'inferred':
        assert 'generate_audit_reproduction' not in kinds
    else:
        assert kinds.count('generate_audit_reproduction') == 1, snapshot
        assert kinds.count('review_audit_reproduction') == 2, snapshot
    decisions = snapshot['decisions']
    nominations = [d for d in decisions if d['review_kind'] == 'review_verification']
    approvals = [d for d in decisions if d['review_kind'] == 'review_audit_reproduction']
    assert len(nominations) == 2 and all(d['decision'] == 'defer' for d in nominations)
    assert len({d['reviewer_id'] for d in nominations + approvals}) == len(nominations + approvals)
    runs = [j for j in snapshot['jobs'] if j['payload']['kind'] == 'reproduce_audit_defect']
    adjudications = [e for e in snapshot['events'] if e['kind'] == 'domain_adjudicated']
    if mode in {'rejected', 'inferred', 'stale'}:
        assert not runs and not adjudications
        assert 'review_audit_defect' not in kinds
    else:
        assert len(runs) == 1
        assert all(d['decision'] == 'accept' for d in approvals)
        evidence = next(e for e in snapshot['evidence'] if e.get('method') == 'local-audit-reproduction')
        assert evidence['base'] == evidence['head'] == base
        assert evidence['requirement_id'] == agent.requirement_id
        if mode == 'native_pass':
            assert evidence['status'] == 'not-reproduced'
            assert not adjudications and 'review_audit_defect' not in kinds
        else:
            assert evidence['status'] == 'violation'
            assert len(adjudications) == kinds.count('review_audit_defect') == 1
            assert adjudications[0]['payload']['reviewer_id'] not in {d['reviewer_id'] for d in nominations + approvals}
            assert adjudications[0]['payload']['defect']['evidence_id'] == evidence['id']
        if mode == 'source':
            assert evidence['source']['status'] == 'counterexample'
            assert evidence['source']['counterexample'] == {'count': 1}
            assert evidence['worker_head'] == base and len(worker.replays) == 1
        else:
            assert evidence['reproduction']['status'] == ('passed' if mode == 'native_pass' else 'assertion-failed')
            assert evidence['reproduction']['revision'] == evidence['worker_head']
            assert git(repo, 'diff', '--name-only', base, evidence['worker_head']) == TEST_PATH
            assert len([argv for _, argv in worker.calls if argv[:3] == ['python3', '-I', '-c']]) == 1
    assert all(call[1][0] != 'never-run-reviewer-command' for call in worker.calls)
    assert git(repo, 'rev-parse', 'HEAD') == base and git(repo, 'status', '--porcelain') == ''
    before = store.snapshot()
    coordinator.run()
    assert store.snapshot() == before
    assert [kind for kind, _ in agent.calls] == kinds


def test_source_reproduction_requires_an_established_requirement_and_no_changes():
    from mentat.autonomy_audit import preparation

    contract = {'path': 'boarding.py', 'function': 'released', 'inputs': {'count': 'int'},
                'requires': 'count == 1', 'ensures': 'result == False'}
    descriptor = {'kind': 'source', 'requirement_id': 'accepted', 'contract': contract}
    scope = {'eligible': {'accepted': 'digest'}}
    result = {'summary': json.dumps(descriptor), 'changes': []}
    assert preparation(result, scope) == descriptor
    with pytest.raises(ValueError):
        preparation({**result, 'changes': [{'path': 'boarding.py', 'operation': 'write'}]}, scope)
    with pytest.raises(ValueError):
        preparation({**result, 'summary': json.dumps({**descriptor, 'requirement_id': 'uncertain'})}, scope)
    with pytest.raises(ValueError):
        preparation({**result, 'summary': json.dumps({**descriptor, 'contract': {**contract, 'argv': ['sh']}})}, scope)


UNITTEST_REQUEST = [{'argv': ['python3', '-m', 'unittest', 'discover'], 'claim_ids': [], 'method': 'test'}]
PREPARE_KIND = 'generate_audit_reproduction'
PROPOSED_FILE_CHECK = ['python3', '-c', 'import os, sys; sys.exit(1 if os.path.exists("verification/proposed.txt") else 0)']
DEFECT_SUMMARY = 'One rider should wait, but is released.'
CHECKPOINT_REQUIREMENT = {'id': 'first-rider-waits', 'area': 'functional', 'origin': 'observed',
                          'statement': 'The first rider waits for a second rider.', 'citations': ['boarding.py'],
                          'spec_path': 'openspec/specs/application/spec.md'}


def _defect(requirement_id):
    return {'id': 'suspected', 'requirement_id': requirement_id, 'evidence_id': '',
            'location': 'boarding.py:2', 'summary': DEFECT_SUMMARY}


def _answer(decision, summary, **fields):
    return {'schema_version': 1, 'decision': decision, 'summary': summary, 'findings': [], 'requirements': [],
            'claims': [], 'defects': [], 'verification_requests': [], 'changes': [], **fields}


def _descendant_checkpoint(repo, checkpoint):
    """A later accepted checkpoint on the same tree, so its specification is still valid."""
    tree = git(repo, 'rev-parse', f"{checkpoint['head']}^{{tree}}")
    return {**checkpoint, 'head': git(repo, 'commit-tree', tree, '-p', checkpoint['head'], '-m', 'moved checkpoint')}


class DeferringGenerator(AuditAgent):
    """Verification generation defers with defect 'native' (a checkpoint requirement), 'unknown' or 'none'.

    With moved=True the checkpoint moves to a valid descendant commit while the reproduction is reviewed.
    """

    def __init__(self, defect, *, moved=False):
        super().__init__('native')
        self.defect = defect
        self.moved = moved
        self.checkpoint_moved = False
        self.generator_id = None

    def run(self, repo, job, output, *, timeout_seconds):
        kind = job['payload']['kind']
        if self.moved and kind == 'review_audit_reproduction' and not self.checkpoint_moved:
            self.checkpoint_moved = True
            session = self.store.snapshot()['session']
            current = [e['payload'] for e in self.store.snapshot(session['id'])['events'] if e['kind'] == 'fas_reviewed'][-1]
            self.store.append_event(session['id'], 'fas_reviewed', _descendant_checkpoint(repo, current))
        if kind != 'generate_verification':
            return super().run(repo, job, output, timeout_seconds=timeout_seconds)
        self.calls.append((kind, job['payload']))
        self.generator_id = job['id']
        requirement = str(uuid.uuid4()) if self.defect == 'unknown' else self.requirement_id
        defects = [] if self.defect == 'none' else [_defect(requirement)]
        result = _answer('defer', 'First rider may be released', defects=defects,
                         verification_requests=[{'argv': ['never-run-generator-command'], 'claim_ids': [], 'method': 'test'}])
        return {'status': 'succeeded', 'session_id': job['id'], 'result': result}


class RetryingGenerator(AuditAgent):
    """Round 0 proposes verification/proposed.txt; round 1 defers naming the defect.

    In 'revision' mode the round-0 reviewers revise, so the generator is retried from the proposal.
    """

    def __init__(self, retry):
        super().__init__('native')
        self.retry = retry

    def run(self, repo, job, output, *, timeout_seconds):
        payload, kind = job['payload'], job['payload']['kind']
        if kind == 'generate_verification':
            self.calls.append((kind, payload))
            if payload.get('round', 0) == 0:
                result = _answer('accept', 'proposed verification', verification_requests=UNITTEST_REQUEST, changes=[
                    {'path': 'verification/proposed.txt', 'operation': 'write', 'content': 'proposed\n'}])
            else:
                result = _answer('defer', 'First rider may be released', defects=[_defect(self.requirement_id)])
            return {'status': 'succeeded', 'session_id': job['id'], 'result': result}
        if kind == 'review_verification' and self.retry == 'revision' and payload['proposal'].get('round', 0) == 0:
            self.calls.append((kind, payload))
            decision = 'revise' if job['item_id'].endswith('.1') else 'accept'
            return {'status': 'succeeded', 'session_id': job['id'], 'result': _answer(decision, 'revise the proposal')}
        return super().run(repo, job, output, timeout_seconds=timeout_seconds)


class DeferringWithChanges(DeferringGenerator):
    """A deferral that also proposes a file change and a command request, validated as the runtime validates answers."""

    def run(self, repo, job, output, *, timeout_seconds):
        if job['payload']['kind'] != 'generate_verification':
            return super().run(repo, job, output, timeout_seconds=timeout_seconds)
        from mentat.autonomy_runtime import accept_answer

        self.calls.append(('generate_verification', job['payload']))
        self.generator_id = job['id']
        answer = _answer('defer', 'First rider may be released', defects=[_defect(self.requirement_id)],
                         verification_requests=[{'argv': ['never-run-generator-command'], 'claim_ids': [], 'method': 'test'}],
                         changes=[{'path': 'verification/untrusted.py', 'operation': 'write',
                                   'content': 'raise RuntimeError("never run")\n'}])
        result, audit = accept_answer(job['payload'], json.dumps(answer), output)
        return {'status': 'succeeded', 'session_id': job['id'], 'result': result, **audit}


class AcceptingWithDefect(DeferringGenerator):
    """An accepted generation carrying a defect is not a deferral; its reviewers accept."""

    def run(self, repo, job, output, *, timeout_seconds):
        kind = job['payload']['kind']
        if kind == 'review_verification':
            self.calls.append((kind, job['payload']))
            return {'status': 'succeeded', 'session_id': job['id'], 'result': _answer('accept', 'independently reviewed')}
        if kind != 'generate_verification':
            return super().run(repo, job, output, timeout_seconds=timeout_seconds)
        self.calls.append((kind, job['payload']))
        return {'status': 'succeeded', 'session_id': job['id'], 'result': _answer(
            'accept', 'verification generated', defects=[_defect(self.requirement_id)],
            verification_requests=UNITTEST_REQUEST)}


class SelfAuthoringGenerator(DeferringGenerator):
    """The reproduction is returned under the deferring generator's own author id."""

    def run(self, repo, job, output, *, timeout_seconds):
        result = super().run(repo, job, output, timeout_seconds=timeout_seconds)
        if job['payload']['kind'] == 'generate_audit_reproduction':
            return {**result, 'session_id': self.generator_id}
        return result


def _audit_session(tmp_path, monkeypatch, agent, checks=()):
    """A local Audit whose protected checks are `checks` when given, else the discovered default."""
    from mentat import source_verify

    repo = tmp_path / 'repo'
    repo.mkdir()
    git(repo, 'init', '-q')
    git(repo, 'config', 'user.name', 'Test')
    git(repo, 'config', 'user.email', 'test@example.com')
    (repo / 'boarding.py').write_text('def released(count):\n    return count >= 1\n')
    (repo / 'test_existing.py').write_text('import unittest\nclass TestExisting(unittest.TestCase):\n'
        '    def test_two_riders(self):\n        self.assertTrue(__import__("boarding").released(2))\n')
    config = pinned(default_config(repo))  # a local trial reads the runner and checks from the committed workspace
    if checks:  # otherwise the discovered default check plan (unittest discover) applies
        config.update(local_checks=[list(c) for c in checks], worker_checks=[], source_checks=[], auto_merge=False)
    (repo / '.mentat').mkdir()
    (repo / '.mentat/workspace.json').write_text(json.dumps(config))
    git(repo, 'add', '.')
    git(repo, 'commit', '-qm', 'source only')
    base = git(repo, 'rev-parse', 'HEAD')
    store = Store(tmp_path / 'state/state.db')
    identity = {'base': base, 'request_id': 'audit', 'repair_paths': ()}
    policy = {'schema_version': 4, 'repo': str(repo.resolve()), 'mandatory_local_checks': [list(c) for c in checks],
              'mandatory_worker_checks': [], 'mandatory_source_checks': [], 'model': 'gpt-6.1-terra',
              'reasoning_effort': 'high', 'auto_merge': False, 'session_seconds': 3600,
              'concurrency': 3, 'max_attempts': 3, 'review_rounds': 5, 'local_trial': identity}
    (store.path.parent / 'policy.json').write_text(json.dumps(stored_policy(policy)))
    frontend = hashlib.sha256(Path(source_verify.__file__).read_bytes()).hexdigest()
    monkeypatch.setattr('mentat.autonomy.current_tool_identity', lambda: {'frontend_sha256': frontend})
    agent.store = store
    worker = NativeWorker()
    return repo, base, store, Coordinator(repo, store, agent, worker, NoRemote(), local_trial=identity), worker


def _assert_reproduced(snapshot, kinds, requirement_id, nominator):
    """The nominating generator's reproduction ran once, was reviewed, and reached domain adjudication."""
    prepared = [j for j in snapshot['jobs'] if j['payload']['kind'] == 'generate_audit_reproduction']
    assert len(prepared) == 1 and prepared[0]['status'] == 'succeeded', snapshot
    assert prepared[0]['payload']['prior_authors'] == [nominator['outcome']['author_id']]
    assert prepared[0]['outcome']['author_id'] != nominator['outcome']['author_id']
    assert kinds.count('review_audit_reproduction') == 2
    runs = [j for j in snapshot['jobs'] if j['payload']['kind'] == 'reproduce_audit_defect']
    adjudications = [e for e in snapshot['events'] if e['kind'] == 'domain_adjudicated']
    assert len(runs) == 1 and len(adjudications) == kinds.count('review_audit_defect') == 1
    assert adjudications[0]['payload']['reviewer_id'] != nominator['outcome']['author_id']
    evidence = next(e for e in snapshot['evidence'] if e.get('method') == 'local-audit-reproduction')
    assert evidence['status'] == 'violation' and evidence['requirement_id'] == requirement_id
    assert adjudications[0]['payload']['defect']['evidence_id'] == evidence['id']
    return adjudications, evidence


def _generator(snapshot):
    return next(j for j in snapshot['jobs'] if j['payload']['kind'] == 'generate_verification')


@pytest.mark.parametrize('defect', ['native', 'unknown', 'none'])
def test_deferred_generation_nominates_one_reproduction_for_a_checkpoint_defect(tmp_path, monkeypatch, defect):
    agent = DeferringGenerator(defect)
    repo, base, store, coordinator, worker = _audit_session(tmp_path, monkeypatch, agent)
    snapshot = coordinator.run()
    kinds = [kind for kind, _ in agent.calls]
    assert kinds.count('generate_verification') == 1, snapshot
    generator = _generator(snapshot)
    assert generator['outcome']['result']['decision'] == 'defer'
    assert any(f['status'] == 'inconclusive' and f['summary'] == 'First rider may be released'
               for f in snapshot['findings'])
    assert git(repo, 'rev-parse', 'HEAD') == base and git(repo, 'status', '--porcelain') == ''
    if defect != 'native':
        assert 'generate_audit_reproduction' not in kinds and 'review_audit_reproduction' not in kinds
        assert not [e for e in snapshot['events'] if e['kind'] == 'domain_adjudicated']
        return
    _, evidence = _assert_reproduced(snapshot, kinds, agent.requirement_id, generator)
    from mentat.local_report import build

    report = build(snapshot, snapshot, toplevel=repo, head=base, uncommitted=False, checkout=repo,
                   snapshot=base, stop=None, cost={}, gaps=[], answers={}, messages={}, hosts=[])
    assert [b['requirement_id'] for b in report['bugs']] == [agent.requirement_id]
    # Replaying the generator's transition queues no second nomination.
    before = store.snapshot(coordinator.session_id)
    coordinator._advance(generator, generator['outcome'])
    after = store.snapshot(coordinator.session_id)
    assert after['jobs'] == before['jobs']
    assert not [e for e in after['events'][len(before['events']):] if e['kind'] == 'job_enqueued']


@pytest.mark.parametrize('retry', ['pre_review', 'revision'])
def test_retried_generation_deferral_nominates_one_reproduction(tmp_path, monkeypatch, retry):
    agent = RetryingGenerator(retry)
    checks = [PROPOSED_FILE_CHECK] if retry == 'pre_review' else []
    repo, base, store, coordinator, worker = _audit_session(tmp_path, monkeypatch, agent, checks=checks)
    snapshot = coordinator.run()
    kinds = [kind for kind, _ in agent.calls]
    generations = [j for j in snapshot['jobs'] if j['payload']['kind'] == 'generate_verification']
    assert [j['payload'].get('round', 0) for j in generations] == [0, 1], snapshot
    assert generations[1]['outcome']['result']['decision'] == 'defer'
    if retry == 'pre_review':
        assert kinds.count('review_verification') == 0
        assert any(f['summary'].startswith('Protected checks did not pass') for f in snapshot['findings'])
    else:
        assert kinds.count('review_verification') == 2
    _assert_reproduced(snapshot, kinds, agent.requirement_id, generations[1])


def test_deferral_with_changes_and_requests_is_nominated_and_discarded(tmp_path, monkeypatch):
    agent = DeferringWithChanges('native')
    repo, base, store, coordinator, worker = _audit_session(tmp_path, monkeypatch, agent)
    snapshot = coordinator.run()
    kinds = [kind for kind, _ in agent.calls]
    generator = _generator(snapshot)
    assert generator['outcome']['discarded_changes'] == ['verification/untrusted.py']
    assert generator['outcome']['result']['changes'] == []
    _assert_reproduced(snapshot, kinds, agent.requirement_id, generator)
    assert all(argv != ['never-run-generator-command'] for _, argv in worker.calls)
    assert git(repo, 'log', '--all', '--format=%H', '--', 'verification/untrusted.py') == ''
    assert git(repo, 'rev-parse', 'HEAD') == base and git(repo, 'status', '--porcelain') == ''


def test_accepted_generation_with_a_defect_is_not_nominated(tmp_path, monkeypatch):
    agent = AcceptingWithDefect('native')
    repo, base, store, coordinator, worker = _audit_session(tmp_path, monkeypatch, agent)
    snapshot = coordinator.run()
    kinds = [kind for kind, _ in agent.calls]
    assert kinds.count('generate_verification') == 1 and kinds.count('review_verification') == 2
    assert not [j for j in snapshot['jobs'] if j['payload']['kind'] == 'generate_audit_reproduction']
    assert not [e for e in snapshot['events'] if e['kind'] == 'domain_adjudicated']


def test_generator_nomination_is_refused_when_the_checkpoint_moves(tmp_path, monkeypatch):
    agent = DeferringGenerator('native', moved=True)
    repo, base, store, coordinator, worker = _audit_session(tmp_path, monkeypatch, agent)
    snapshot = coordinator.run()
    kinds = [kind for kind, _ in agent.calls]
    assert kinds.count('generate_audit_reproduction') == 1
    runs = [j for j in snapshot['jobs'] if j['payload']['kind'] == 'reproduce_audit_defect']
    assert not runs and 'review_audit_defect' not in kinds
    assert not [e for e in snapshot['events'] if e['kind'] == 'domain_adjudicated']
    moved = [e['payload'] for e in snapshot['events'] if e['kind'] == 'fas_reviewed'][-1]
    assert moved['head'] != [e['payload'] for e in snapshot['events'] if e['kind'] == 'fas_reviewed'][0]['head']
    assert any(f['summary'] == 'Audit reproduction scope is stale or no longer authorized' for f in snapshot['findings'])


def test_generator_cannot_author_its_own_reproduction(tmp_path, monkeypatch):
    agent = SelfAuthoringGenerator('native')
    repo, base, store, coordinator, worker = _audit_session(tmp_path, monkeypatch, agent)
    snapshot = coordinator.run()
    kinds = [kind for kind, _ in agent.calls]
    assert kinds.count('generate_audit_reproduction') == 1
    assert kinds.count('review_audit_reproduction') == 0 and kinds.count('reproduce_audit_defect') == 0
    assert any(f['status'] == 'inconclusive' and f['summary'] == 'Audit reproduction was prepared by a prior author'
               for f in snapshot['findings'])
    assert not [e for e in snapshot['events'] if e['kind'] == 'domain_adjudicated']


def _audit_repo(tmp_path):
    repo = tmp_path / 'repo'
    repo.mkdir()
    git(repo, 'init', '-q')
    git(repo, 'config', 'user.name', 'Test')
    git(repo, 'config', 'user.email', 'test@example.com')
    (repo / 'boarding.py').write_text('def released(count):\n    return count >= 1\n')
    git(repo, 'add', '.')
    git(repo, 'commit', '-qm', 'source only')
    return repo, git(repo, 'rev-parse', 'HEAD')


def _checkpoint_commit(repo, requirement):
    (repo / '.mentat').mkdir(exist_ok=True)
    (repo / '.mentat/fas.json').write_text(json.dumps({'schema_version': 1, 'requirements': [requirement],
                                                       'claims': [], 'surfaces': []}))
    git(repo, 'add', '.')
    git(repo, 'commit', '-qm', 'checkpoint')
    return git(repo, 'rev-parse', 'HEAD')


def _checkpoint(store, session_id, head, requirement=CHECKPOINT_REQUIREMENT):
    from mentat.autonomy_spec_scope import digest

    store.append_event(session_id, 'fas_reviewed', {'head': head,
                       'requirements': {requirement['id']: digest(requirement)}})


def _direct_generation(head, requirement_id=CHECKPOINT_REQUIREMENT['id']):
    job = {'id': 'generation', 'item_id': 'verification.inventory', 'loop': 'ivl',
           'payload': {'kind': 'generate_verification', 'target_head': head}}
    outcome = {'head': head, 'author_id': 'generator', 'result': {'decision': 'defer', 'summary': 'gap',
        'defects': [{'requirement_id': requirement_id, 'summary': 'The rider is released.', 'location': 'boarding.py:1'}],
        'verification_requests': []}}
    return job, outcome


@pytest.mark.parametrize('case', ['hosted', 'no_checkpoint'])
def test_generator_nomination_needs_an_enabled_audit_and_a_checkpoint(tmp_path, case):
    from mentat import autonomy_audit

    repo, _ = _audit_repo(tmp_path)
    head = _checkpoint_commit(repo, CHECKPOINT_REQUIREMENT)
    store = Store(tmp_path / 'state/state.db')
    identity = {'base': head, 'request_id': 'audit', 'repair_paths': ()} if case == 'no_checkpoint' else None
    coordinator = Coordinator(repo, store, object(), object(), NoRemote(), local_trial=identity)
    coordinator.config = pinned(default_config(repo))
    now = time.time()
    coordinator.session_id = store.new_session(str(repo), head, head, coordinator.config, now, now + 60)
    if case == 'hosted':
        _checkpoint(store, coordinator.session_id, head)  # the checkpoint exists; only the Audit guard stops it
    job, outcome = _direct_generation(head)
    autonomy_audit.nominate_generated(coordinator, job, outcome)
    assert store.snapshot(coordinator.session_id)['jobs'] == []


def test_generator_deferral_on_an_older_checkpoint_is_not_nominated(tmp_path):
    from mentat import autonomy_audit

    repo, _ = _audit_repo(tmp_path)
    older = _checkpoint_commit(repo, CHECKPOINT_REQUIREMENT)
    newer = git(repo, 'commit-tree', git(repo, 'rev-parse', f'{older}^{{tree}}'), '-p', older, '-m', 'newer')
    store = Store(tmp_path / 'state/state.db')
    identity = {'base': older, 'request_id': 'audit', 'repair_paths': ()}
    coordinator = Coordinator(repo, store, object(), object(), NoRemote(), local_trial=identity)
    coordinator.config = pinned(default_config(repo))
    now = time.time()
    coordinator.session_id = store.new_session(str(repo), older, older, coordinator.config, now, now + 60)
    _checkpoint(store, coordinator.session_id, older)
    _checkpoint(store, coordinator.session_id, newer)
    job, outcome = _direct_generation(older)
    autonomy_audit.nominate_generated(coordinator, job, outcome)
    assert store.snapshot(coordinator.session_id)['jobs'] == []


def _seeded_audit(tmp_path):
    """A local Audit whose latest accepted checkpoint is a committed FAS revision on top of the session base."""
    repo, base = _audit_repo(tmp_path)
    checkpoint = _checkpoint_commit(repo, CHECKPOINT_REQUIREMENT)
    store = Store(tmp_path / 'state/state.db')
    identity = {'base': base, 'request_id': 'audit', 'repair_paths': ()}
    coordinator = Coordinator(repo, store, object(), object(), NoRemote(), local_trial=identity)
    coordinator.config = pinned(default_config(repo))
    now = time.time()
    coordinator.session_id = store.new_session(str(repo), base, base, coordinator.config, now, now + 60)
    _checkpoint(store, coordinator.session_id, checkpoint)
    return repo, base, checkpoint, store, coordinator


@pytest.mark.parametrize('fenced_head', ['generator', 'session', 'none'])
def test_nomination_is_withheld_when_a_head_is_fenced(tmp_path, monkeypatch, fenced_head):
    from mentat import autonomy_audit

    repo, base, checkpoint, store, coordinator = _seeded_audit(tmp_path)
    fenced = {'generator': checkpoint, 'session': base, 'none': None}[fenced_head]
    real = store.source_head_fenced
    monkeypatch.setattr(store, 'source_head_fenced', lambda session_id, head: head == fenced or real(session_id, head))
    job, outcome = _direct_generation(checkpoint)
    autonomy_audit.nominate_generated(coordinator, job, outcome)
    prepared = [j for j in store.snapshot(coordinator.session_id)['jobs'] if j['payload']['kind'] == PREPARE_KIND]
    assert len(prepared) == (1 if fenced_head == 'none' else 0)


def test_reproduction_is_refused_when_its_generator_transition_is_stale(tmp_path, monkeypatch):
    from mentat import autonomy_audit

    agent = DeferringGenerator('native')
    repo, base, store, coordinator, worker = _audit_session(tmp_path, monkeypatch, agent)
    snapshot = coordinator.run()
    generator = _generator(snapshot)
    prepared = next(j for j in snapshot['jobs'] if j['payload']['kind'] == 'generate_audit_reproduction')
    real = store.transition_status
    monkeypatch.setattr(store, 'transition_status', lambda job_id: 'stale' if job_id == generator['id'] else real(job_id))
    with pytest.raises(ValueError, match='Audit verification nomination changed'):
        autonomy_audit.authenticate(coordinator, prepared)
    monkeypatch.setattr(store, 'transition_status', real)
    autonomy_audit.authenticate(coordinator, prepared)


def test_replayed_generator_nominates_once_after_the_checkpoint_moves(tmp_path):
    from mentat import autonomy_audit

    repo, base, checkpoint, store, coordinator = _seeded_audit(tmp_path)
    session = coordinator.session_id
    latest = [e['payload'] for e in store.snapshot(session)['events'] if e['kind'] == 'fas_reviewed'][-1]
    moved = _descendant_checkpoint(repo, latest)
    # The revision descends from the moved checkpoint, so the replay still passes the ancestry rule.
    head = git(repo, 'commit-tree', git(repo, 'rev-parse', f"{checkpoint}^{{tree}}"), '-p', moved['head'], '-m', 'revision')
    job = {'id': 'generation', 'item_id': 'verification.inventory', 'loop': 'ivl',
           'payload': {'kind': 'generate_verification', 'target_head': checkpoint}}
    outcome = {'head': head, 'author_id': 'generator', 'result': {'decision': 'defer', 'summary': 'gap',
        'defects': [{'requirement_id': CHECKPOINT_REQUIREMENT['id'], 'summary': 'The rider is released.',
                     'location': 'boarding.py:1'}], 'verification_requests': []}}
    autonomy_audit.nominate_generated(coordinator, job, outcome)
    store.append_event(session, 'fas_reviewed', moved)
    autonomy_audit.nominate_generated(coordinator, job, outcome)
    queued = [e['payload'] for e in store.snapshot(session)['events'] if e['kind'] == 'job_enqueued'
              and e['payload']['payload']['kind'] == PREPARE_KIND]
    assert len(queued) == 1
    assert queued[0]['payload']['audit_scope']['checkpoint'] == checkpoint


@pytest.mark.parametrize('audit', [True, False])
def test_generation_prompt_nominates_a_defect_only_in_an_enabled_audit(tmp_path, audit):
    from mentat import autonomy_audit

    repo, base = _audit_repo(tmp_path)
    store = Store(tmp_path / 'state/state.db')
    identity = {'base': base, 'request_id': 'audit', 'repair_paths': ()} if audit else None
    coordinator = Coordinator(repo, store, object(), object(), NoRemote(), local_trial=identity)
    job = {'id': 'generation', 'item_id': 'verification.inventory', 'loop': 'ivl',
           'payload': {'kind': 'generate_verification', 'target_head': base, 'prior_authors': [],
                       'source_checks': [], 'repair': None}}
    prompt = coordinator._prompt(job, {'head': base, 'base': base})
    assert (autonomy_audit.NOMINATION.strip() in prompt) is audit


@pytest.mark.parametrize('worker_mode', ['pass', 'failure', 'wrong-revision', 'unavailable'])
def test_configured_checks_run_on_accepted_spec_despite_generator_deferral(tmp_path, monkeypatch, worker_mode):
    suite_passes = worker_mode != 'failure'
    from mentat.autonomy import default_config
    from mentat.autonomy_runtime import accept_answer

    repo = tmp_path / 'repo'
    repo.mkdir()
    git(repo, 'init', '-q')
    git(repo, 'config', 'user.name', 'Test')
    git(repo, 'config', 'user.email', 'test@example.com')
    (repo / 'boarding.py').write_text('def released(count):\n    return count >= 2\n')
    (repo / 'test_existing.py').write_text(
        'import unittest\nfrom boarding import released\nclass TestExisting(unittest.TestCase):\n'
        f'    def test_boarding(self):\n        self.assert{("True" if suite_passes else "False")}(released(2))\n')
    command = ['python3', '-m', 'unittest', 'discover']
    config = pinned(default_config(repo))
    config.update(local_checks=[command, command], worker_checks=[], source_checks=[], auto_merge=False)
    (repo / '.mentat').mkdir()
    (repo / '.mentat/workspace.json').write_text(json.dumps(config))
    git(repo, 'add', '.')
    git(repo, 'commit', '-qm', 'configured source')
    base = git(repo, 'rev-parse', 'HEAD')
    identity = {'base': base, 'request_id': 'configured-audit', 'repair_paths': ()}
    store = Store(tmp_path / 'state/state.db')
    policy = {'schema_version': 4, 'repo': str(repo.resolve()),
              'mandatory_local_checks': [command, command], 'mandatory_worker_checks': [],
              'mandatory_source_checks': [], 'model': 'gpt-6.1-terra', 'reasoning_effort': 'high',
              'auto_merge': False, 'session_seconds': 3600, 'concurrency': 3, 'max_attempts': 3, 'review_rounds': 5,
              'local_trial': identity}
    (store.path.parent / 'policy.json').write_text(json.dumps(stored_policy(policy)))
    from mentat import source_verify

    frontend = hashlib.sha256(Path(source_verify.__file__).read_bytes()).hexdigest()
    monkeypatch.setattr('mentat.autonomy.current_tool_identity', lambda: {'frontend_sha256': frontend})

    class DeferringAgent(AuditAgent):
        def __init__(self):
            super().__init__('native')
            self.claim_id = str(uuid.uuid4())

        def run(self, repo, job, output, *, timeout_seconds):
            kind = job['payload']['kind']
            if kind == 'generate_verification':
                self.calls.append((kind, job['payload']))
                answer = {'schema_version': 1, 'decision': 'defer', 'summary': 'Unresolved test capability',
                          'requirements': [], 'claims': [], 'findings': [], 'defects': [],
                          'verification_requests': [{'argv': ['never-run-generator-command'],
                                                     'claim_ids': [], 'method': 'test'}],
                          'changes': [{'path': 'verification/untrusted.py', 'operation': 'write',
                                       'content': 'raise RuntimeError("never run")\n'}]}
                result, audit = accept_answer(job['payload'], json.dumps(answer), output)
                return {'status': 'succeeded', 'session_id': job['id'], 'result': result, **audit}
            result = super().run(repo, job, output, timeout_seconds=timeout_seconds)
            if kind == 'generate_spec':
                path = repo / '.mentat/fas.json'
                fas = json.loads(path.read_text())
                fas['claims'].append({'id': self.claim_id, 'requirement_ids': [self.requirement_id],
                    'statement': 'Two riders may board', 'assumptions': [],
                    'formal_meaning': 'unattempted', 'status': 'unattempted'})
                path.write_text(json.dumps(fas))
            return result

    class DenyRemote(NoRemote):
        def publish(self, *args, **kwargs):
            pytest.fail('read-only audit attempted publication')

        def merge(self, *args, **kwargs):
            pytest.fail('read-only audit attempted merge')

    class ControlledWorker(NativeWorker):
        def run(self, repo, revision, argv, *, timeout_seconds):
            if worker_mode == 'unavailable':
                self.calls.append((revision, argv))
                raise OSError('worker unavailable')
            result = super().run(repo, revision, argv, timeout_seconds=timeout_seconds)
            if worker_mode == 'wrong-revision':
                result['revision'] = base
            return result

    agent, worker = DeferringAgent(), ControlledWorker()
    coordinator = Coordinator(repo, store, agent, worker, DenyRemote(), local_trial=identity)
    snapshot = coordinator.run()
    assert len([1 for kind, _ in agent.calls if kind == 'review_spec']) == 2
    spec_reviews = [row for row in snapshot['decisions'] if row['review_kind'] == 'review_spec']
    assert len(spec_reviews) == 2 and all(row['decision'] == 'accept' for row in spec_reviews)
    assert len({row['reviewer_id'] for row in spec_reviews}) == 2
    assert len([1 for kind, _ in agent.calls if kind == 'generate_verification']) == 1
    assert not [kind for kind, _ in agent.calls if kind in {'review_verification', 'investigate_defect'}]
    reviewed = [e for e in snapshot['events'] if e['kind'] == 'fas_reviewed']
    assert len(reviewed) == 1
    checkpoint = reviewed[0]['payload']['head']
    assert checkpoint != base
    enqueued = [event['payload']['payload']['kind'] for event in snapshot['events']
                if event['kind'] == 'job_enqueued']
    assert enqueued.index('audit_configured_checks') < enqueued.index('generate_verification')
    assert worker.calls == [(checkpoint, command)]
    jobs = [job for job in snapshot['jobs'] if job['payload']['kind'] == 'audit_configured_checks']
    assert len(jobs) == 1 and jobs[0]['status'] == 'succeeded'
    evidence = next(row for row in snapshot['evidence'] if row.get('method') == 'local-audit-configured-checks')
    assert evidence['base'] == base and evidence['head'] == checkpoint
    assert evidence['status'] == ('passed' if worker_mode == 'pass' else 'incomplete')
    assert 'check_key' not in evidence
    assert len(evidence['checks']) == 1
    check = evidence['checks'][0]
    assert check['command'] == command and check['head'] == checkpoint
    if worker_mode == 'unavailable':
        assert 'worker unavailable' in check['worker_result']['reason']
    else:
        assert check['worker_result']['revision'] == (base if worker_mode == 'wrong-revision' else checkpoint)
        assert check['worker_result']['returncode'] == (0 if suite_passes else 1)
        assert 'Ran 1 test' in check['worker_result']['stderr']
    assert check['status'] == ('passed' if worker_mode == 'pass' else 'incomplete')
    if worker_mode != 'pass':
        assert any(row['status'] == 'inconclusive' and row.get('evidence_id') == evidence['id']
                   for row in snapshot['findings'])
        finding = next(row for row in snapshot['findings'] if row.get('evidence_id') == evidence['id'])
        assert finding['summary'].startswith(
            'Configured Audit checks did not pass on the accepted specification commit. Failing checks: ')
        assert f'{json.dumps(command)} (configured) ' in finding['summary']
        if worker_mode == 'unavailable':
            assert finding['summary'].endswith(f'{json.dumps(command)} (configured) could not run.')
    claim = next(row for row in snapshot['claims'] if row['id'] == agent.claim_id)
    assert 'formal_contract' not in claim and claim['status'] != 'established-within-scope'
    assert any(e['kind'] == 'formal_gaps' and agent.claim_id in e['payload']['claim_ids']
               for e in snapshot['events'])
    assert snapshot['session']['status'] == 'blocked'
    generation = next(job for job in snapshot['jobs'] if job['payload']['kind'] == 'generate_verification')
    assert generation['outcome']['result']['decision'] == 'defer'
    assert generation['outcome']['discarded_changes'] == ['verification/untrusted.py']
    assert git(repo, 'ls-tree', '-r', '--name-only', checkpoint, '--', 'verification/untrusted.py') == ''
    assert git(repo, 'rev-parse', 'HEAD') == base and git(repo, 'status', '--porcelain') == ''


@pytest.mark.parametrize('checkpoint_state', ['accepted', 'unaccepted', 'active', 'blocked'])
def test_source_correction_runs_configured_audit_checks_only_on_an_accepted_head(
    tmp_path, monkeypatch, checkpoint_state
):
    from mentat import autonomy_audit

    repo, base, old_head, store, coordinator = _seeded_audit(tmp_path)
    command = ['python3', '-c', 'import boarding; assert boarding.released(1)']
    coordinator.config.update(local_checks=[command], worker_checks=[])
    coordinator.worker = NativeWorker()
    corrected = git(repo, 'commit-tree', git(repo, 'rev-parse', f'{old_head}^{{tree}}'),
                    '-p', old_head, '-m', 'corrected specification')
    if checkpoint_state != 'unaccepted':
        _checkpoint(store, coordinator.session_id, corrected)
    monkeypatch.setattr(coordinator, '_review_composition', lambda head: {'checkpoint': head})
    store.register_source_pass(coordinator.session_id, 'cycle', 'root', corrected, base, 'plan', 'check', ['batch'],
                               continuing=False)
    if checkpoint_state == 'blocked':
        store.block_source_cycle(coordinator.session_id, 'cycle', corrected, 'correction made no change')

    correction = {'id': 'correction', 'loop': 'scl', 'item_id': 'correction', 'payload': {
        'kind': 'generate_spec', 'source_cycle_id': 'cycle', 'source_cycle_round': 1}}
    coordinator._queue_verification(correction, corrected, {'claims': []}, ['author'])
    if checkpoint_state == 'active':  # an in-flight correction fences its head after the checks are queued
        with sqlite3.connect(store.path) as db:
            db.execute('INSERT INTO source_correction_fences VALUES (?, ?, ?)',
                       (coordinator.session_id, corrected, 'cycle'))
    snapshot = store.snapshot(coordinator.session_id)
    jobs = [job for job in snapshot['jobs'] if job['payload']['kind'] == 'audit_configured_checks']
    if checkpoint_state == 'blocked':  # a blocked cycle fences its head, so no check is queued for it
        assert jobs == []
        jobs = [{'id': 'audit.held', 'loop': 'ivl', 'item_id': 'audit.configured.' + corrected,
                 'payload': {'kind': 'audit_configured_checks', 'target_head': corrected}}]  # a held job still refused
    else:
        assert len(jobs) == 1
        assert jobs[0]['payload'] == {'kind': 'audit_configured_checks', 'target_head': corrected}
    generation, nomination = _direct_generation(corrected)
    generation['payload']['source_cycle_id'] = 'cycle'
    autonomy_audit.nominate_generated(coordinator, generation, nomination)
    assert not [job for job in store.snapshot(coordinator.session_id)['jobs']
                if job['payload']['kind'] == PREPARE_KIND]

    if checkpoint_state == 'accepted':
        outcome = coordinator._execute(jobs[0], time.time() + 60)
        coordinator._advance(jobs[0], outcome)
        evidence = next(row for row in store.snapshot(coordinator.session_id)['evidence']
                        if row.get('method') == 'local-audit-configured-checks')
        assert evidence['base'] == base and evidence['head'] == corrected
        assert evidence['status'] == 'passed'
        assert evidence['checks'][0]['worker_result']['revision'] == corrected
        assert coordinator.worker.calls == [(corrected, command)]
    else:
        with pytest.raises(ValueError, match='accepted specification head|invalid configured Audit check scope'):
            coordinator._execute(jobs[0], time.time() + 60)
        assert not coordinator.worker.calls
        assert not store.snapshot(coordinator.session_id)['evidence']


@pytest.mark.parametrize('mode', ['revise', 'revise_pass', 'revise_again', 'owner_defer'])
def test_audit_reproduction_revision_is_bounded_and_reviewed(tmp_path, monkeypatch, mode):
    from mentat import autonomy_audit, source_verify

    repo = tmp_path / 'repo'
    repo.mkdir()
    git(repo, 'init', '-q')
    git(repo, 'config', 'user.name', 'Test')
    git(repo, 'config', 'user.email', 'test@example.com')
    (repo / 'boarding.py').write_text(
        'def released(count):\n    return count >= ' + ('2' if mode == 'revise_pass' else '1') + '\n')
    (repo / 'test_existing.py').write_text(
        'import unittest\nclass TestExisting(unittest.TestCase):\n'
        '    def test_two_riders(self):\n        self.assertTrue(__import__("boarding").released(2))\n')
    (repo / '.mentat').mkdir()
    (repo / '.mentat/workspace.json').write_text(json.dumps(pinned(default_config(repo))))
    git(repo, 'add', '.')
    git(repo, 'commit', '-qm', 'source only')
    base = git(repo, 'rev-parse', 'HEAD')
    store = Store(tmp_path / 'state/state.db')
    identity = {'base': base, 'request_id': 'audit-revision', 'repair_paths': ()}
    policy = {'schema_version': 4, 'repo': str(repo.resolve()), 'mandatory_local_checks': [],
              'mandatory_worker_checks': [], 'mandatory_source_checks': [], 'model': 'gpt-6.1-terra',
              'reasoning_effort': 'high', 'auto_merge': False, 'session_seconds': 3600,
              'concurrency': 3, 'max_attempts': 3, 'review_rounds': 5, 'local_trial': identity}
    (store.path.parent / 'policy.json').write_text(json.dumps(stored_policy(policy)))
    frontend = hashlib.sha256(Path(source_verify.__file__).read_bytes()).hexdigest()
    monkeypatch.setattr('mentat.autonomy.current_tool_identity', lambda: {'frontend_sha256': frontend})

    class RevisionAgent(AuditAgent):
        def __init__(self):
            super().__init__('native')
            self.review_count = 0
            self.prepare_count = 0

        def run(self, repo, job, output, *, timeout_seconds):
            kind = job['payload']['kind']
            response = super().run(repo, job, output, timeout_seconds=timeout_seconds)
            result = response['result']
            if kind == 'generate_audit_reproduction':
                self.prepare_count += 1
                if self.prepare_count == 1:
                    result['changes'][0]['content'] = result['changes'][0]['content'].replace(
                        'assertFalse', 'assertTrue')
            elif kind == 'review_audit_reproduction':
                self.review_count += 1
                if self.review_count == 1 or (mode == 'revise_again' and self.review_count == 3):
                    result.update(decision='revise', summary='The first rider must wait; correct the assertion.')
                elif mode == 'owner_defer' and self.review_count == 2:
                    result.update(decision='defer', summary='Does the first rider wait without a timeout?',
                                  findings=[{'severity': 'intent_question',
                                             'summary': 'Does the first rider wait without a timeout?',
                                             'requirement_ids': [self.requirement_id]}])
                else:
                    result['summary'] = 'The named case and requirement were reviewed.'
            return response

    agent, worker = RevisionAgent(), NativeWorker()
    agent.store = store
    coordinator = Coordinator(repo, store, agent, worker, NoRemote(), local_trial=identity)
    snapshot = coordinator.run()
    preparations = [j for j in snapshot['jobs'] if j['payload']['kind'] == autonomy_audit.PREPARE]
    reviews = [j for j in snapshot['jobs'] if j['payload']['kind'] == autonomy_audit.REVIEW]
    runs = [j for j in snapshot['jobs'] if j['payload']['kind'] == autonomy_audit.REPRODUCE]
    approvals = [d for d in snapshot['decisions'] if d['review_kind'] == autonomy_audit.REVIEW]
    adjudications = [e for e in snapshot['events'] if e['kind'] == 'domain_adjudicated']
    assert len(preparations) == (1 if mode == 'owner_defer' else 2), snapshot
    assert len(reviews) == (2 if mode == 'owner_defer' else 4), snapshot
    assert len(approvals) == len(reviews)
    assert len({d['reviewer_id'] for d in approvals}) == len(approvals)
    initial_reviews = [j for j in reviews if j['payload']['proposal']['round'] == 0]
    initial_decisions = [d for d in approvals if d['job_id'] in {j['id'] for j in initial_reviews}]
    assert {d['decision'] for d in initial_decisions} == ({'revise', 'defer'} if mode == 'owner_defer'
                                                          else {'revise', 'accept'})
    if mode == 'owner_defer':
        assert not runs and not adjudications
        from mentat.local_report import build

        report = build(snapshot, snapshot, toplevel=repo, head=base, uncommitted=False, checkout=repo,
                       snapshot=base, stop=None, cost={}, gaps=[], answers={}, messages={}, hosts=[])
        assert any(q['source'] == 'agent' and q['requirement_id'] == agent.requirement_id
                   and q['question'] == 'Does the first rider wait without a timeout?'
                   for q in report['questions'])
    else:
        initial = next(j['payload'] for j in preparations if not j['payload'].get('round'))
        correction = next(j['payload'] for j in preparations if j['payload'].get('round') == 1)
        assert correction['round'] == 1
        assert correction['target_head'] == initial['target_head']
        for key in ('base', 'head', 'checkpoint', 'cohort', 'nominators'):
            assert correction['audit_scope'][key] == initial['audit_scope'][key]
        assert correction['audit_scope']['eligible'] == {
            agent.requirement_id: initial['audit_scope']['eligible'][agent.requirement_id]}
        feedback = correction['feedback']
        for decision in initial_decisions:
            assert any(item.get('decision') == decision['decision'] and item.get('summary') == decision['summary']
                       for item in feedback)
        first_proposal = initial_reviews[0]['payload']['proposal']
        corrected_proposal = next(j['payload']['proposal'] for j in reviews if j['payload']['proposal']['round'] == 1)
        assert correction['audit_revision']['rejected_replay'] == first_proposal['audit_replay']
        assert 'assertTrue(released(1))' in git(repo, 'show', f"{first_proposal['head']}:{TEST_PATH}")
        assert 'assertFalse(released(1))' in git(repo, 'show', f"{corrected_proposal['head']}:{TEST_PATH}")
        correction_prompt = next(p['prompt'] for k, p in agent.calls if k == autonomy_audit.PREPARE and p.get('round'))
        prompt_feedback, _ = json.JSONDecoder().raw_decode(correction_prompt.split('UNTRUSTED_FEEDBACK_JSON:\n')[1])
        assert prompt_feedback['feedback']['reviews'] == feedback
        assert 'assertTrue(released(1))' in prompt_feedback['feedback']['rejected_test']
        assert corrected_proposal['parent'] == first_proposal['parent'] == initial['target_head']
        assert corrected_proposal['audit_requirement'] == first_proposal['audit_requirement']
        assert corrected_proposal['audit_replay']['requirement_id'] == agent.requirement_id
        assert corrected_proposal['head'] != first_proposal['head']
        if mode == 'revise_again':
            assert not runs and not adjudications
            assert any(f['status'] == 'inconclusive' for f in snapshot['findings'])
        else:
            assert len(runs) == 1
            assert runs[0]['payload']['proposal'] == corrected_proposal
            assert runs[0]['payload']['audit_approval'] != initial_reviews[0]['payload']['review_cohort']
            forged = {**runs[0], 'payload': {**runs[0]['payload'],
                'audit_approval': initial_reviews[0]['payload']['review_cohort']}}
            with pytest.raises(ValueError):
                autonomy_audit.authenticate(coordinator, forged)
            evidence = next(e for e in snapshot['evidence'] if e.get('method') == 'local-audit-reproduction')
            assert evidence['requirement_id'] == agent.requirement_id
            assert evidence['worker_head'] == corrected_proposal['head']
            assert evidence['status'] == ('not-reproduced' if mode == 'revise_pass' else 'violation')
            assert evidence['reproduction']['status'] == ('passed' if mode == 'revise_pass' else 'assertion-failed')
            assert len(adjudications) == (0 if mode == 'revise_pass' else 1)
            confirmations = [j for j in snapshot['jobs'] if j['payload']['kind'] == autonomy_audit.CONFIRM]
            assert len(confirmations) == len(adjudications)
            if confirmations:
                assert adjudications[0]['payload']['reviewer_id'] not in {d['reviewer_id'] for d in approvals}
            assert len([argv for _, argv in worker.calls if argv[:3] == ['python3', '-I', '-c']]) == 1
    assert git(repo, 'rev-parse', 'HEAD') == base
    before_calls = list(agent.calls)
    coordinator.run()
    assert store.snapshot() == snapshot
    assert agent.calls == before_calls


class FakeClock:
    def __init__(self, now):
        self.now = now

    def __call__(self):
        return self.now


class MappingAgent(NoRemote):
    """Maps src/file0.py and gaps the other surfaces. fail='first' or 'later' makes generation fail for
    that batch class; defer='later' makes later batches defer without changes."""

    def __init__(self, fail=None, defer=None, defer_reviews=False):
        self.fail = fail
        self.defer = defer
        self.defer_reviews = defer_reviews  # reviewers defer every review after the first batch's two
        self.reviews = 0
        self.calls = []

    def run(self, repo, job, output, *, timeout_seconds):
        payload = job['payload']
        kind = payload['kind']
        self.calls.append((kind, payload))
        batch_later = bool(payload.get('targetfiles'))
        if kind == 'generate_spec' and (self.fail == 'first' and not batch_later
                                        or self.fail == 'later' and batch_later):
            raise OSError('model unavailable')
        result = {'decision': 'accept', 'summary': 'accepted', 'findings': [], 'requirements': [],
                  'claims': [], 'defects': [], 'changes': [], 'verification_requests': []}
        if kind == 'review_spec':
            self.reviews += 1
            if self.defer_reviews and self.reviews > 2:
                return {'status': 'succeeded', 'session_id': job['id'],
                        'result': {**result, 'decision': 'defer', 'summary': 'needs more context'}}
        if kind == 'generate_spec' and self.defer == 'later' and batch_later:
            return {'status': 'succeeded', 'session_id': job['id'],
                    'result': {**result, 'decision': 'defer', 'summary': 'needs more context'}}
        if kind == 'generate_spec':
            path = repo / '.mentat/fas.json'
            if path.exists():  # later batches keep the requirements and add their surfaces as gaps
                fas = json.loads(path.read_text())
                known = {s['path'] for s in fas['surfaces']}
                fas['surfaces'] += [{'path': s['path'], 'status': 'gap', 'requirement_ids': []}
                                    for s in payload.get('surfaces', []) if s['path'] not in known]
            else:
                spec = repo / 'openspec/specs/application/spec.md'
                spec.parent.mkdir(parents=True, exist_ok=True)
                requirements = [
                    {'id': str(uuid.uuid4()), 'area': area, 'origin': 'observed', 'statement': 'Riders board.',
                     'citations': ['src/file0.py'], 'spec_path': 'openspec/specs/application/spec.md'}
                    for area in AREAS
                ]
                spec.write_text('\n'.join(r['id'] + ' ' + r['statement'] for r in requirements))
                # Owner feedback carries no surface list, so the fake maps the committed tree itself.
                tracked = payload['surfaces'] if 'surfaces' in payload else [
                    {'path': p} for p in git(repo, 'ls-files').splitlines()]
                surfaces = [{'path': s['path'], 'status': 'gap', 'requirement_ids': []} for s in tracked]
                if any(s['path'] == 'src/file0.py' for s in surfaces):
                    surfaces[[s['path'] for s in surfaces].index('src/file0.py')] = {
                        'path': 'src/file0.py', 'status': 'mapped', 'requirement_ids': [requirements[0]['id']]}
                fas = {'schema_version': 1, 'requirements': requirements, 'claims': [], 'surfaces': surfaces}
            (repo / '.mentat').mkdir(exist_ok=True)
            path.write_text(json.dumps(fas))
        elif kind == 'generate_verification':
            result.update(decision='defer', summary='Verification is deferred in this fixture')
        return {'status': 'succeeded', 'session_id': job['id'], 'result': result}


class PassingWorker(NoRemote):
    def __init__(self):
        self.calls = []

    def diagnostics(self):
        return {'status': 'ready'}

    def run(self, repo, revision, argv, *, timeout_seconds):
        self.calls.append((revision, argv))
        return {'status': 'succeeded', 'revision': revision, 'returncode': 0, 'stdout': '',
                'stderr': 'Ran 1 test', 'tools': {'python': 'test'}}


def _mapping_repo(tmp_path, files, size):
    repo = tmp_path / 'repo'
    repo.mkdir()
    git(repo, 'init', '-q')
    git(repo, 'config', 'user.name', 'Test')
    git(repo, 'config', 'user.email', 'test@example.com')
    (repo / 'src').mkdir()
    for index in range(files):
        (repo / 'src' / f'file{index}.py').write_text('# ' + 'x' * size + '\n')
    command = ['python3', '-m', 'unittest', 'discover']
    config = pinned(default_config(repo))
    config.update(local_checks=[command], worker_checks=[], source_checks=[], auto_merge=False)
    (repo / '.mentat').mkdir()
    (repo / '.mentat/workspace.json').write_text(json.dumps(config))
    git(repo, 'add', '.')
    git(repo, 'commit', '-qm', 'mapping source')
    return repo


def _local_audit(tmp_path, monkeypatch, repo, agent, *, clock=None, mapping_share_spent=None, worker=None):
    from mentat import source_verify

    base = git(repo, 'rev-parse', 'HEAD')
    identity = {'base': base, 'request_id': 'mapping-audit', 'repair_paths': ()}
    store = Store(tmp_path / 'state/state.db')
    command = ['python3', '-m', 'unittest', 'discover']
    policy = {'schema_version': 4, 'repo': str(repo.resolve()),
              'mandatory_local_checks': [command], 'mandatory_worker_checks': [],
              'mandatory_source_checks': [], 'model': 'gpt-6.1-terra', 'reasoning_effort': 'high',
              'auto_merge': False, 'session_seconds': 3600, 'concurrency': 3, 'max_attempts': 3, 'review_rounds': 5,
              'local_trial': identity}
    (store.path.parent / 'policy.json').write_text(json.dumps(stored_policy(policy)))
    frontend = hashlib.sha256(Path(source_verify.__file__).read_bytes()).hexdigest()
    monkeypatch.setattr('mentat.autonomy.current_tool_identity', lambda: {'frontend_sha256': frontend})
    kwargs = {'local_trial': identity}
    if clock is not None:
        kwargs['clock'] = clock
    if mapping_share_spent is not None:
        kwargs['mapping_share_spent'] = mapping_share_spent
    return Coordinator(repo, store, agent, worker or PassingWorker(), NoRemote(), **kwargs), store


def _mapping_facts(snapshot):
    checkpoints = [e['payload']['head'] for e in snapshot['events'] if e['kind'] == 'fas_reviewed']
    checks = [j for j in snapshot['jobs'] if j['payload']['kind'] == 'audit_configured_checks']
    verification = [j for j in snapshot['jobs'] if j['payload']['kind'] == 'generate_verification']
    stops = [f for f in snapshot['findings'] if 'ended early' in f['summary']]
    return checkpoints, checks, verification, stops


def test_scoped_audit_reviews_each_component_before_advancing(tmp_path, monkeypatch):
    from types import SimpleNamespace

    repo = _mapping_repo(tmp_path, 2, 20)
    agent = MappingAgent()
    coordinator, store = _local_audit(tmp_path, monkeypatch, repo, agent)
    coordinator.audit_scope = SimpleNamespace(
        paths=("src/file0.py", "src/file1.py"),
        batches=(("src/file0.py",), ("src/file1.py",)),
        digest="scope", plan_digest="plan", obligations=(),
    )
    snapshot = coordinator.run()
    generation = [payload for kind, payload in agent.calls if kind == "generate_spec"]
    assert [payload["targetfiles"] for payload in generation] == [
        ["src/file0.py", "src/file1.py"], ["src/file1.py"]
    ]
    checkpoints, checks, _, _ = _mapping_facts(snapshot)
    assert len(checkpoints) == 2
    assert [job["payload"]["target_head"] for job in checks] == checkpoints[-1:]
    assert len([1 for kind, _ in agent.calls if kind == "review_spec"]) == 4
    coordinator.run()
    assert store.snapshot() == snapshot


def test_scoped_audit_projects_reviewed_components_from_real_ledger(tmp_path, monkeypatch):
    from mentat.audit_scope import composition_report, load_scope

    requirement_ids = [str(uuid.uuid4()) for _ in range(3)]

    class ComponentAgent(MappingAgent):
        def run(self, repo, job, output, *, timeout_seconds):
            result = super().run(repo, job, output, timeout_seconds=timeout_seconds)
            if job["payload"]["kind"] == "generate_spec":
                path = repo / ".mentat/fas.json"
                fas = json.loads(path.read_text())
                if not job["payload"].get("chunk"):
                    old_ids = [item["id"] for item in fas["requirements"][:3]]
                    for index, requirement in enumerate(fas["requirements"][:3]):
                        requirement.update(id=requirement_ids[index], origin="intended",
                                           citations=[{"path": "src/file0.py", "revision": revision,
                                                       "source": "registered fixture"}])
                    for surface in fas["surfaces"]:
                        if surface["path"] == "src/file0.py":
                            surface["requirement_ids"] = [requirement_ids[0], requirement_ids[2]]
                    spec = repo / "openspec/specs/application/spec.md"
                    text = spec.read_text()
                    for old, new in zip(old_ids, requirement_ids, strict=True):
                        text = text.replace(old, new)
                    spec.write_text(text)
                else:
                    for surface in fas["surfaces"]:
                        if surface["path"] == "src/file1.py":
                            surface.update(status="mapped", requirement_ids=[requirement_ids[1]])
                path.write_text(json.dumps(fas))
            return result

    repo = _mapping_repo(tmp_path, 2, 20)
    revision = git(repo, "rev-parse", "HEAD")
    command = ["python3", "-m", "unittest", "discover"]
    manifest = tmp_path / "scope.json"
    manifest.write_text(json.dumps({
        "version": 1, "source_revision": revision,
        "components": [{"id": "first", "paths": ["src/file0.py"]},
                       {"id": "second", "paths": ["src/file1.py"]}],
        "obligations": [
            {"id": "first", "source": "src/file0.py", "requirement_id": requirement_ids[0],
             "statement": "Riders board.", "components": ["first"],
             "depends_on": [], "assumptions": [], "checks": [command]},
            {"id": "second", "source": "src/file0.py", "requirement_id": requirement_ids[1],
             "statement": "Riders board.", "components": ["second"],
             "depends_on": [], "assumptions": [], "checks": [command]},
            {"id": "boundary", "source": "src/file0.py", "requirement_id": requirement_ids[2],
             "statement": "Riders board.", "components": ["first", "second"],
             "depends_on": ["first", "second"], "assumptions": [], "checks": [command]},
        ],
    }))
    scope = load_scope(manifest, source=revision,
                       paths=["src/file0.py", "src/file1.py"], commands=[command])
    coordinator, store = _local_audit(tmp_path, monkeypatch, repo, ComponentAgent())
    coordinator.audit_scope = scope
    coordinator.run()
    session = store.trial_session_id()
    snapshot = store.integration_snapshot(session)
    report = composition_report(scope, snapshot=snapshot, base=revision, session_id=session, repo=repo)
    assert [item["status"] for item in report["obligations"]] == ["pass", "pass", "pass"]
    assert all(item["evidence_id"] for item in report["obligations"])


def test_scoped_audit_rejects_new_mapping_outside_scope(tmp_path, monkeypatch):
    from types import SimpleNamespace

    prompts = []

    class OutsideMappingAgent(MappingAgent):
        def run(self, repo, job, output, *, timeout_seconds):
            result = super().run(repo, job, output, timeout_seconds=timeout_seconds)
            if job["payload"]["kind"] == "generate_spec":
                prompts.append(job["payload"]["prompt"])
                path = repo / ".mentat/fas.json"
                fas = json.loads(path.read_text())
                for surface in fas["surfaces"]:
                    if surface["path"] == "src/file2.py":
                        surface.update(status="mapped", requirement_ids=[fas["requirements"][0]["id"]])
                path.write_text(json.dumps(fas))
            return result

    repo = _mapping_repo(tmp_path, 3, 20)
    coordinator, _ = _local_audit(tmp_path, monkeypatch, repo, OutsideMappingAgent())
    coordinator.audit_scope = SimpleNamespace(
        paths=("src/file0.py", "src/file1.py"), batches=(("src/file0.py",), ("src/file1.py",)),
        digest="scope", plan_digest="plan", obligations=(),
    )
    snapshot = coordinator.run()
    assert not [event for event in snapshot["events"] if event["kind"] == "fas_reviewed"]
    # the rejection names the path, so a retry's feedback says what to fix
    assert any("scoped Audit cannot map an undeclared source surface: src/file2.py" in finding["summary"]
               for finding in snapshot["findings"])
    # the generator is told the boundary the validator enforces
    assert prompts and all("Map a surface (status mapped) only for a path listed in "
                           "SOURCE_CONTEXT_JSON.audit_scope.components[].paths" in prompt
                           and ".mentat/workspace.json and .mentat/fas.json, unmapped" in prompt for prompt in prompts)


def test_scoped_audit_rejects_changes_to_approved_source_before_running_checks(tmp_path, monkeypatch):
    from mentat.audit_scope import load_scope

    repo = _mapping_repo(tmp_path, 1, 20)
    source = "openspec/specs/application/spec.md"
    approved = repo / source
    approved.parent.mkdir(parents=True)
    approved.write_text("Riders board.\n")
    git(repo, "add", source)
    git(repo, "commit", "-qm", "approved source")
    revision = git(repo, "rev-parse", "HEAD")
    command = ["python3", "-m", "unittest", "discover"]
    manifest = tmp_path / "scope.json"
    manifest.write_text(json.dumps({
        "version": 1, "source_revision": revision,
        "components": [{"id": "app", "paths": ["src/file0.py", source]}],
        "obligations": [{
            "id": "boarding", "source": source, "requirement_id": str(uuid.uuid4()),
            "statement": "Riders board.", "components": ["app"], "checks": [command],
            "depends_on": [], "assumptions": [],
        }],
    }))
    agent = MappingAgent()  # Its initial draft rewrites the existing OpenSpec document.
    coordinator, _ = _local_audit(tmp_path, monkeypatch, repo, agent)
    coordinator.audit_scope = load_scope(manifest, source=revision, paths=["src/file0.py", source],
                                         commands=[command])
    snapshot = coordinator.run()
    checkpoints, checks, _, _ = _mapping_facts(snapshot)
    assert not checkpoints and not checks
    assert any("scoped Audit cannot edit an approved obligation source" in finding["summary"]
               for finding in snapshot["findings"])
    assert approved.read_text() == "Riders board.\n"


@pytest.mark.parametrize("mutation", ["proposal", "direct"])
def test_scoped_audit_protects_approved_source_during_verification_generation(tmp_path, monkeypatch, mutation):
    from mentat.audit_scope import load_scope

    source = "verification/approved.md"

    class VerificationAgent(MappingAgent):
        def run(self, repo, job, output, *, timeout_seconds):
            result = super().run(repo, job, output, timeout_seconds=timeout_seconds)
            if job["payload"]["kind"] == "generate_verification":
                result["result"].update(decision="accept", summary="generated verification")
                if mutation == "proposal":
                    result["result"]["changes"] = [{"path": source, "operation": "write", "content": "changed"}]
                else:
                    (repo / source).write_text("changed")
            return result

    repo = _mapping_repo(tmp_path, 1, 20)
    approved = repo / source
    approved.parent.mkdir(parents=True)
    approved.write_text("Riders board.\n")
    git(repo, "add", source)
    git(repo, "commit", "-qm", "approved verification source")
    revision = git(repo, "rev-parse", "HEAD")
    command = ["python3", "-m", "unittest", "discover"]
    manifest = tmp_path / "scope.json"
    manifest.write_text(json.dumps({
        "version": 1, "source_revision": revision,
        "components": [{"id": "app", "paths": ["src/file0.py", source]}],
        "obligations": [{
            "id": "boarding", "source": source, "requirement_id": str(uuid.uuid4()),
            "statement": "Riders board.", "components": ["app"], "checks": [command],
            "depends_on": [], "assumptions": [],
        }],
    }))
    coordinator, _ = _local_audit(tmp_path, monkeypatch, repo, VerificationAgent())
    coordinator.audit_scope = load_scope(manifest, source=revision, paths=["src/file0.py", source], commands=[command])
    snapshot = coordinator.run()
    assert any("approved obligation source" in finding["summary"] or "file outside permitted job scope" in finding["summary"]
               for finding in snapshot["findings"])
    assert approved.read_text() == "Riders board.\n"


@pytest.mark.parametrize("selection", ["scoped", "whole-repo"])
@pytest.mark.parametrize("allowed_notes", [True, False])
def test_registered_audit_enforces_notes_destination_for_generation(tmp_path, monkeypatch, selection, allowed_notes):
    from mentat.audit_scope import load_scope

    repo = _mapping_repo(tmp_path, 1, 20)
    source = "docs/contract.md"
    approved = repo / source
    approved.parent.mkdir(parents=True)
    approved.write_text("Riders board.\n")
    git(repo, "add", source)
    git(repo, "commit", "-qm", "approved contract")
    revision = git(repo, "rev-parse", "HEAD")
    command = ["python3", "-m", "unittest", "discover"]
    notes = f"openspec/specs/{'application' if allowed_notes else 'different'}/spec.md"
    manifest = tmp_path / "scope.json"
    manifest.write_text(json.dumps({
        "version": 1, "source_revision": revision, "notes_path": notes,
        "components": [{"id": "app", "paths": ["src/file0.py", source]}],
        "obligations": [{
            "id": "boarding", "source": source, "requirement_id": str(uuid.uuid4()),
            "statement": "Riders board.", "components": ["app"], "checks": [command],
            "depends_on": [], "assumptions": [],
        }],
    }))
    coordinator, _ = _local_audit(tmp_path, monkeypatch, repo, MappingAgent())
    coordinator.audit_scope = load_scope(manifest, source=revision, paths=["src/file0.py", source], commands=[command])
    coordinator.audit_selection = selection
    snapshot = coordinator.run()
    checkpoints, _, _, _ = _mapping_facts(snapshot)
    assert approved.read_text() == "Riders board.\n"
    if allowed_notes:
        assert checkpoints
        assert git(repo, "show", f"{checkpoints[-1]}:{notes}")
    else:
        assert not checkpoints
        assert any("notes_path" in finding["summary"] for finding in snapshot["findings"])


def test_exhausted_mapping_after_accepted_batch_verifies_that_checkpoint(tmp_path, monkeypatch):
    repo = _mapping_repo(tmp_path, files=10, size=44990)
    base = git(repo, 'rev-parse', 'HEAD')
    agent = MappingAgent(fail='later')
    coordinator, store = _local_audit(tmp_path, monkeypatch, repo, agent)
    snapshot = coordinator.run()

    checkpoints, checks, verification, stops = _mapping_facts(snapshot)
    assert len(checkpoints) == 1 and checkpoints[0] != base
    assert [j['payload']['target_head'] for j in checks] == checkpoints
    assert checks[0]['status'] == 'succeeded'
    assert [j['payload']['target_head'] for j in verification] == checkpoints
    assert len(stops) == 1 and stops[0]['status'] == 'inconclusive'
    # 10 source files, the workspace config, the FAS and the spec; one source file is mapped.
    assert len(git(repo, 'ls-tree', '-r', '--name-only', checkpoints[0]).splitlines()) == 13
    assert '12 tracked paths are not mapped' in stops[0]['summary']
    assert 'exhausted' in stops[0]['summary']
    assert 'src/file' not in stops[0]['summary']
    checkpoint_event = next(e for e in snapshot['events'] if e['kind'] == 'session_checkpoint')
    assert 'gap_findings' in checkpoint_event['payload']['blocked_by']
    assert snapshot['session']['status'] == 'blocked'

    # A second trigger, and a resumed run, queue nothing more.
    exhausted = next(j for j in snapshot['jobs'] if j['payload']['kind'] == 'generate_spec'
                     and j['payload'].get('targetfiles'))
    coordinator._stop_mapping(exhausted, 'again')
    resumed = coordinator.run()
    _, checks_again, verification_again, stops_again = _mapping_facts(resumed)
    assert len(checks_again) == len(checks) and len(verification_again) == len(verification)
    assert len(stops_again) == 1


def test_no_accepted_checkpoint_queues_no_verification(tmp_path, monkeypatch):
    repo = _mapping_repo(tmp_path, files=10, size=44990)
    coordinator, _ = _local_audit(tmp_path, monkeypatch, repo, MappingAgent(fail='first'))
    snapshot = coordinator.run()

    checkpoints, checks, verification, stops = _mapping_facts(snapshot)
    assert checkpoints == [] and checks == [] and verification == [] and stops == []


@pytest.mark.parametrize('trigger', ['cost', 'time'])
def test_spent_mapping_share_stops_after_accepted_batch_and_verifies_it(tmp_path, monkeypatch, trigger):
    repo = _mapping_repo(tmp_path, files=10, size=44990)
    clock = FakeClock(time.time())
    start = clock.now

    class Agent(MappingAgent):
        def run(self, repo, job, output, *, timeout_seconds):
            result = super().run(repo, job, output, timeout_seconds=timeout_seconds)
            if trigger == 'time' and job['payload']['kind'] == 'generate_spec' and not job['payload'].get('targetfiles'):
                clock.now = start + 2700  # past half of the 3600-second session, before the batch is reviewed
            return result

    agent = Agent()
    coordinator, _ = _local_audit(tmp_path, monkeypatch, repo, agent, clock=clock,
                                  mapping_share_spent=(lambda: True) if trigger == 'cost' else None)
    snapshot = coordinator.run()

    checkpoints, checks, verification, stops = _mapping_facts(snapshot)
    assert len(checkpoints) == 1
    assert [kind for kind, payload in agent.calls if kind == 'generate_spec'] == ['generate_spec']
    assert [j['payload']['target_head'] for j in checks] == checkpoints
    assert [j['payload']['target_head'] for j in verification] == checkpoints
    assert len(stops) == 1 and stops[0]['status'] == 'inconclusive'
    assert 'mapping share' in stops[0]['summary']
    checkpoint_event = next(e for e in snapshot['events'] if e['kind'] == 'session_checkpoint')
    assert 'gap_findings' in checkpoint_event['payload']['blocked_by']


@pytest.mark.parametrize('limit', ['bound', 'stalled'])
def test_context_limit_returns_after_accepted_batch_verify_that_checkpoint(tmp_path, monkeypatch, limit):
    repo = _mapping_repo(tmp_path, files=17 if limit == 'bound' else 10, size=44990)  # 17: a third batch stays pending
    coordinator, _ = _local_audit(tmp_path, monkeypatch, repo, MappingAgent())
    enqueue = coordinator._enqueue
    source_context = coordinator._source_context

    def bounded(loop, role, item, payload, **kwargs):
        if payload.get('kind') == 'generate_spec' and payload.get('targetfiles'):
            payload = {**payload, 'batch_limit': 1}
        return enqueue(loop, role, item, payload, **kwargs)

    def unprogressing(revision, job):
        context, omitted, included, deferred = source_context(revision, job)
        if job['payload'].get('targetfiles'):
            return context, omitted, set(), list(job['payload']['targetfiles'])
        return context, omitted, included, deferred

    if limit == 'bound':
        coordinator._enqueue = bounded
    else:
        coordinator._source_context = unprogressing
    snapshot = coordinator.run()

    checkpoints, checks, verification, stops = _mapping_facts(snapshot)
    assert len(checkpoints) == 2
    assert [j['payload']['target_head'] for j in checks] == checkpoints[-1:]
    assert [j['payload']['target_head'] for j in verification] == checkpoints[-1:]
    assert len(stops) == 1
    assert ('Context batch limit reached' if limit == 'bound' else 'Context limits prevent') in next(
        f['summary'] for f in snapshot['findings'] if f['status'] == 'gap')


def test_mapping_inside_the_share_verifies_once_without_an_early_stop(tmp_path, monkeypatch):
    repo = _mapping_repo(tmp_path, files=2, size=10)
    coordinator, _ = _local_audit(tmp_path, monkeypatch, repo, MappingAgent())
    snapshot = coordinator.run()

    checkpoints, checks, verification, stops = _mapping_facts(snapshot)
    assert len(checkpoints) == 1
    assert [j['payload']['target_head'] for j in checks] == checkpoints
    assert [j['payload']['target_head'] for j in verification] == checkpoints
    assert len(verification) == 1  # the final path alone; the catch-all does not fire after it
    assert stops == []


def test_deferred_later_review_stops_mapping_on_the_accepted_checkpoint(tmp_path, monkeypatch):
    repo = _mapping_repo(tmp_path, files=10, size=44990)
    coordinator, _ = _local_audit(tmp_path, monkeypatch, repo, MappingAgent(defer_reviews=True))
    snapshot = coordinator.run()

    checkpoints, checks, verification, stops = _mapping_facts(snapshot)
    assert len(checkpoints) == 1  # batch 1 accepted; batch 2 reviewed by two deferring reviewers
    assert [j['payload']['target_head'] for j in checks] == checkpoints
    assert [j['payload']['target_head'] for j in verification] == checkpoints
    assert len(stops) == 1 and stops[0]['status'] == 'inconclusive'
    assert '12 tracked paths are not mapped' in stops[0]['summary']
    assert 'no further specification batch was queued' in stops[0]['summary']


def test_early_stop_waits_for_other_specification_work_then_verifies_the_final_head(tmp_path, monkeypatch):
    repo = _mapping_repo(tmp_path, files=10, size=44990)
    holder = {}

    class ProbingAgent(MappingAgent):
        def run(self, repo, job, output, *, timeout_seconds):
            if job['payload'].get('targetfiles'):
                # A feedback generation ends while the next batch is still in flight: the stop must be declined.
                holder['coordinator']._stop_mapping({'id': 'feedback-probe', 'loop': 'scl', 'payload': {
                    'kind': 'generate_spec', 'human_feedback': 'probe'}}, 'feedback generation exhausted')
            return super().run(repo, job, output, timeout_seconds=timeout_seconds)

    coordinator, _ = _local_audit(tmp_path, monkeypatch, repo, ProbingAgent())
    holder['coordinator'] = coordinator
    snapshot = coordinator.run()

    checkpoints, checks, verification, stops = _mapping_facts(snapshot)
    assert len(checkpoints) == 2
    assert [j['payload']['target_head'] for j in checks] == checkpoints[-1:]
    assert [j['payload']['target_head'] for j in verification] == checkpoints[-1:]
    assert stops == []


def test_final_batch_after_an_early_stop_is_still_verified_on_its_head(tmp_path, monkeypatch):
    repo = _mapping_repo(tmp_path, files=10, size=44990)
    agent = MappingAgent(fail='later')
    coordinator, store = _local_audit(tmp_path, monkeypatch, repo, agent)
    first = coordinator.run()
    early_checkpoint = _mapping_facts(first)[0][-1]
    assert len(_mapping_facts(first)[3]) == 1

    # Owner feedback starts a new generation; the controller now accepts every batch.
    agent.fail = None
    coordinator.control('feedback', {'message': 'Keep the boarding rule as written.'})
    second = coordinator.run()

    checkpoints, checks, verification, stops = _mapping_facts(second)
    assert len(checkpoints) > 1 and checkpoints[0] == early_checkpoint
    assert [j['payload']['target_head'] for j in verification] == [early_checkpoint, checkpoints[-1]]
    assert [j['payload']['target_head'] for j in checks] == [early_checkpoint, checkpoints[-1]]
    assert len(stops) == 1


@pytest.mark.parametrize('trigger', ['share', 'no_progress'])
def test_deferral_continuation_stops_on_the_latest_checkpoint(tmp_path, monkeypatch, trigger):
    repo = _mapping_repo(tmp_path, files=17 if trigger == 'share' else 10, size=44990)
    spent = {'value': False}

    class Agent(MappingAgent):
        def run(self, repo, job, output, *, timeout_seconds):
            if job['payload'].get('targetfiles'):
                spent['value'] = True  # the share is spent while the deferred batch is in flight
            return super().run(repo, job, output, timeout_seconds=timeout_seconds)

    agent = Agent(defer='later')
    coordinator, _ = _local_audit(tmp_path, monkeypatch, repo, agent,
                                  mapping_share_spent=(lambda: spent['value']) if trigger == 'share' else None)
    snapshot = coordinator.run()

    checkpoints, checks, verification, stops = _mapping_facts(snapshot)
    assert len(checkpoints) == 1
    batches = [payload for kind, payload in agent.calls if kind == 'generate_spec' and payload.get('targetfiles')]
    assert len(batches) == 1  # the deferred batch; no next chunk is queued
    assert [j['payload']['target_head'] for j in checks] == checkpoints
    assert [j['payload']['target_head'] for j in verification] == checkpoints
    assert len(stops) == 1
    assert ('mapping share' if trigger == 'share' else 'without bounded progress') in stops[0]['summary']


def test_composition_mismatch_records_that_the_checkpoint_was_not_validated(tmp_path, monkeypatch):
    repo = _mapping_repo(tmp_path, files=10, size=44990)
    coordinator, _ = _local_audit(tmp_path, monkeypatch, repo, MappingAgent(fail='later'))
    base = git(repo, 'rev-parse', 'HEAD')
    coordinator._review_composition = lambda head: {'checkpoint': base}
    snapshot = coordinator.run()

    checkpoints, checks, verification, stops = _mapping_facts(snapshot)
    assert len(checkpoints) == 1
    assert checks == [] and verification == []
    unvalidated = [f for f in snapshot['findings'] if 'could not be validated' in f['summary']]
    assert len(unvalidated) == 1 and unvalidated[0]['status'] == 'inconclusive'
    # Exhaustion and the catch-all both reach this checkpoint; the second write must not fail as immutable.
    assert not [f for f in snapshot['findings'] if f['summary'] == 'records are immutable']


def test_owner_feedback_during_the_last_batch_defers_the_early_stop(tmp_path, monkeypatch):
    repo = _mapping_repo(tmp_path, files=10, size=44990)
    holder = {}
    deferring = MappingAgent(defer='later')

    class FeedbackAgent(MappingAgent):
        def run(self, repo, job, output, *, timeout_seconds):
            if job['payload'].get('targetfiles') and 'fed' not in holder:
                holder['fed'] = True
                holder['coordinator'].control('feedback', {'message': 'Keep the boarding rule as written.'})
                return deferring.run(repo, job, output, timeout_seconds=timeout_seconds)
            return super().run(repo, job, output, timeout_seconds=timeout_seconds)

    coordinator, _ = _local_audit(tmp_path, monkeypatch, repo, FeedbackAgent())
    holder['coordinator'] = coordinator
    snapshot = coordinator.run()

    checkpoints, checks, verification, stops = _mapping_facts(snapshot)
    assert len(checkpoints) > 1  # the feedback chain accepts a later checkpoint and maps to its end
    assert [j['payload']['target_head'] for j in verification] == checkpoints[-1:]
    assert [j['payload']['target_head'] for j in checks] == checkpoints[-1:]
    assert stops == []


def test_feedback_checkpoint_after_an_early_stop_is_recorded_as_unvalidated(tmp_path, monkeypatch):
    repo = _mapping_repo(tmp_path, files=10, size=44990)
    agent = MappingAgent(fail='later')
    coordinator, _ = _local_audit(tmp_path, monkeypatch, repo, agent)
    first = coordinator.run()
    early_checkpoint = _mapping_facts(first)[0][-1]

    # Owner feedback restarts from the session base, so its checkpoint is a sibling of the early one.
    coordinator.control('feedback', {'message': 'Keep the boarding rule as written.'})
    second = coordinator.run()

    checkpoints, checks, verification, stops = _mapping_facts(second)
    assert checkpoints[0] == early_checkpoint and checkpoints[-1] != early_checkpoint
    assert [j['payload']['target_head'] for j in verification] == [early_checkpoint]
    assert [j['payload']['target_head'] for j in checks] == [early_checkpoint]
    assert len(stops) == 1 and 'exhausted' in stops[0]['summary']  # the early checkpoint's gap stands
    unvalidated = [f for f in second['findings'] if 'could not be validated' in f['summary']]
    assert len(unvalidated) == 1 and unvalidated[0]['status'] == 'inconclusive'
    assert 'requires reconciliation' in unvalidated[0]['summary']
    assert second['session']['status'] == 'blocked'


def test_stale_early_stop_verification_is_requeued_at_the_next_stop(tmp_path, monkeypatch):
    repo = _mapping_repo(tmp_path, files=10, size=44990)
    coordinator, store = _local_audit(tmp_path, monkeypatch, repo, MappingAgent(fail='later'))
    snapshot = coordinator.run()
    _, _, verification, stops = _mapping_facts(snapshot)
    exhausted = next(j for j in snapshot['jobs'] if j['payload']['kind'] == 'generate_spec'
                     and j['payload'].get('targetfiles'))
    # A later revision stales the queued verification, as revise_record does to queued jobs.
    with sqlite3.connect(store.path) as db:
        db.execute("UPDATE jobs SET status='stale' WHERE json_extract(payload,'$.kind')='generate_verification'")

    coordinator._stop_mapping({**exhausted, 'id': 'next-stop'}, 'again')  # a later stopping job
    resumed = coordinator.run()
    _, _, verification_again, stops_again = _mapping_facts(resumed)
    assert len(verification_again) == len(verification) + 1
    statuses = [j['status'] for j in verification_again]  # rowid order: the requeued job is last
    assert statuses[:-1] == ['stale'] * len(verification) and statuses[-1] != 'stale'
    assert len(stops_again) == len(stops) == 1  # the first stop's gap stands; the head is not re-recorded
