import hashlib
import json
import subprocess
import sys
import tempfile
import uuid
from pathlib import Path

import pytest

from mentat.autonomy import AREAS, Coordinator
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
    git(repo, 'add', '.')
    git(repo, 'commit', '-qm', 'source only')
    base = git(repo, 'rev-parse', 'HEAD')
    store = Store(tmp_path / 'state/state.db')
    identity = {'base': base, 'request_id': 'audit', 'repair_paths': ()}
    policy = {'schema_version': 2, 'repo': str(repo.resolve()), 'mandatory_local_checks': [],
              'mandatory_worker_checks': [], 'mandatory_source_checks': [], 'model': 'gpt-6.1-terra',
              'reasoning_effort': 'high', 'auto_merge': False, 'session_seconds': 3600,
              'concurrency': 3, 'max_attempts': 3, 'local_trial': identity}
    (store.path.parent / 'policy.json').write_text(json.dumps(policy))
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
    assert git(repo, 'rev-parse', 'HEAD') == base and not (repo / '.mentat').exists()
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
