import hashlib
import json
import subprocess
import sys

import pytest

from mentat.autonomy_audit_runtime import TEST_PATH, run_native_case, valid_case

REVISION = 'a' * 40


class FakeAuditWorker:
    def __init__(self):
        self.calls = []

    def run(self, repo, revision, argv, *, timeout_seconds):
        self.calls.append((repo, revision, argv, timeout_seconds))
        result = subprocess.run([sys.executable, *argv[1:]], cwd=repo, text=True,
                                capture_output=True, timeout=timeout_seconds)
        return {'revision': revision, 'status': 'succeeded', 'returncode': result.returncode,
                'stdout': result.stdout, 'stderr': result.stderr, 'tools': {'worker': 'test'}}


def run_case(tmp_path, source, *, framework='unittest', case='TestBoarding.test_first_waits'):
    path = tmp_path / TEST_PATH
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(source)
    digest = hashlib.sha256(path.read_bytes()).hexdigest()
    worker = FakeAuditWorker()
    result = run_native_case(worker, tmp_path, REVISION, framework=framework, case=case,
                             artifact_sha256=digest, timeout_seconds=30)
    assert (result['revision'], result['framework'], result['case'], result['artifact_sha256']) == (
        REVISION, framework, case, digest)
    assert result['tools'] == {'worker': 'test'}
    assert len(worker.calls) == 1
    _, revision, argv, timeout = worker.calls[0]
    assert revision == REVISION and timeout == 30
    assert argv[:3] == ['python3', '-I', '-c']
    assert argv[4:] == [framework, case, digest]
    return result


@pytest.mark.parametrize(('framework', 'case', 'expected'), [
    ('unittest', 'TestBoarding.test_first_waits', True),
    ('pytest', 'TestBoarding::test_first_waits', True),
    ('pytest', 'test_first_waits', True),
    ('unittest', 'TestBoarding.test_', False),
    ('unittest', 'TestBoarding.test_first; touch /tmp/pwned', False),
    ('pytest', 'test_first[1]', False),
    ('pytest', '../test_first', False),
    ('pytest', '', False),
    ('other', 'test_first', False),
    ('pytest', None, False),
])
def test_valid_case_restricts_selection_to_one_named_case(framework, case, expected):
    assert valid_case(framework, case) is expected


@pytest.mark.parametrize(('body', 'status'), [
    ('self.assertEqual(1, 1)', 'passed'),
    ('self.assertEqual(1, 2)', 'assertion-failed'),
    ('with self.assertLogs("boarding"): pass', 'assertion-failed'),
    ('with self.assertNoLogs("boarding"): logging.getLogger("boarding").warning("unexpected")', 'assertion-failed'),
    ('raise ValueError("bad")', 'incomplete'),
    ('self.skipTest("skip")', 'incomplete'),
])
def test_unittest_outcomes(tmp_path, body, status):
    source = (
        'import logging\nimport unittest\nclass TestBoarding(unittest.TestCase):\n'
        f'    def test_first_waits(self):\n        {body}\n'
    )
    result = run_case(tmp_path, source)
    assert result['status'] == status
    if status == 'assertion-failed':
        assert result['assertion_line'] == 5


@pytest.mark.parametrize('source', [
    'import unittest\nclass TestBoarding(unittest.TestCase):\n    def setUp(self): assert False\n    def test_first_waits(self): pass\n',
    'import unittest\nclass TestBoarding(unittest.TestCase):\n    def tearDown(self): assert False\n    def test_first_waits(self): pass\n',
    'import unittest\nclass TestBoarding(unittest.TestCase):\n    @classmethod\n    def setUpClass(cls): raise unittest.SkipTest("fixture unavailable")\n    def test_first_waits(self): assert False\n',
    'import unittest\nclass TestBoarding(unittest.TestCase):\n    @classmethod\n    def tearDownClass(cls): raise RuntimeError("cleanup failed")\n    def test_first_waits(self): assert False\n',
    'import unittest\ndef setUpModule(): raise unittest.SkipTest("module unavailable")\nclass TestBoarding(unittest.TestCase):\n    def test_first_waits(self): assert False\n',
    'raise AssertionError("collection")\n',
    'import unittest\nclass TestBoarding(unittest.TestCase):\n    def test_other(self): pass\n',
])
def test_unittest_non_method_failures_are_incomplete(tmp_path, source):
    assert run_case(tmp_path, source)['status'] == 'incomplete'


@pytest.mark.parametrize(('source', 'status'), [
    ('def test_first_waits():\n    assert True\n', 'passed'),
    ('def test_first_waits():\n    assert False\n', 'assertion-failed'),
    ('import pytest\ndef test_first_waits():\n    pytest.skip("skip")\n', 'incomplete'),
    ('import pytest\n@pytest.fixture(autouse=True)\ndef broken():\n    assert False\ndef test_first_waits(): pass\n', 'incomplete'),
    ('import pytest\n@pytest.fixture(autouse=True)\ndef broken():\n    yield\n    assert False\ndef test_first_waits(): pass\n', 'incomplete'),
    ('raise AssertionError("collection")\n', 'incomplete'),
])
def test_pytest_phases(tmp_path, source, status):
    result = run_case(tmp_path, source, framework='pytest', case='test_first_waits')
    assert result['status'] == status
    if status == 'assertion-failed':
        assert result['assertion_line'] == 2


@pytest.mark.parametrize(('framework', 'case', 'source'), [
    ('unittest', 'TestBoarding.test_first_waits',
     'import unittest\nfrom boarding import count\nclass TestBoarding(unittest.TestCase):\n'
     '    def test_first_waits(self): self.assertEqual(count(), 0)\n'),
    ('pytest', 'test_first_waits',
     'from boarding import count\ndef test_first_waits():\n    assert count() == 0\n'),
])
def test_application_assertion_is_distinct_from_the_reviewed_assertion(tmp_path, framework, case, source):
    (tmp_path / 'boarding.py').write_text('def count():\n    assert False, "internal invariant"\n')
    assert run_case(tmp_path, source, framework=framework, case=case)['status'] == 'incomplete'


def test_invalid_request_never_reaches_worker(tmp_path):
    worker = FakeAuditWorker()
    result = run_native_case(worker, tmp_path, REVISION, framework='pytest',
                             case='test_ok; touch evil', artifact_sha256='0' * 64,
                             timeout_seconds=30)
    assert result['status'] == 'incomplete'
    assert not worker.calls
    assert not (tmp_path / 'evil').exists()


@pytest.mark.parametrize('mutation', ['revision', 'status', 'returncode', 'stderr', 'identity', 'schema'])
def test_worker_or_adapter_results_must_bind_exact_request(tmp_path, mutation):
    digest = '0' * 64
    payload = {'status': 'passed', 'framework': 'pytest', 'case': 'test_ok', 'artifact_sha256': digest}
    response = {'revision': REVISION, 'status': 'succeeded', 'returncode': 0,
                'stderr': '', 'stdout': json.dumps(payload), 'tools': {'python': 'test'}}
    if mutation == 'revision':
        response['revision'] = 'b' * 40
    elif mutation == 'status':
        response['status'] = 'failed'
    elif mutation == 'returncode':
        response['returncode'] = 1
    elif mutation == 'stderr':
        response['stderr'] = 'worker error'
    else:
        payload['case' if mutation == 'identity' else 'extra'] = 'unexpected'
        response['stdout'] = json.dumps(payload)

    class Worker:
        def run(self, *args, **kwargs):
            return response

    result = run_native_case(Worker(), tmp_path, REVISION, framework='pytest', case='test_ok',
                             artifact_sha256=digest, timeout_seconds=30)
    assert result['status'] == 'incomplete'


@pytest.mark.parametrize(('revision', 'digest', 'timeout'), [
    ('short', '0' * 64, 30),
    (REVISION, '0' * 63, 30),
    (REVISION, 'A' * 64, 30),
    (REVISION, '0' * 64, 0),
    (REVISION, '0' * 64, 7201),
    (REVISION, '0' * 64, True),
])
def test_invalid_bounds_do_not_call_worker(tmp_path, revision, digest, timeout):
    worker = FakeAuditWorker()
    result = run_native_case(worker, tmp_path, revision, framework='pytest', case='test_ok',
                             artifact_sha256=digest, timeout_seconds=timeout)
    assert result['status'] == 'incomplete'
    assert worker.calls == []


def test_modified_artifact_digest_is_incomplete(tmp_path):
    path = tmp_path / TEST_PATH
    path.parent.mkdir(parents=True)
    path.write_text('def test_ok():\n    assert False\n')
    worker = FakeAuditWorker()
    result = run_native_case(worker, tmp_path, REVISION, framework='pytest', case='test_ok',
                             artifact_sha256='0' * 64, timeout_seconds=30)
    assert result['status'] == 'incomplete'
    assert len(worker.calls) == 1


@pytest.mark.parametrize('error', [OSError('unavailable'), TimeoutError('timeout'), RuntimeError('failed')])
def test_worker_failure_is_incomplete(tmp_path, error):
    class Worker:
        def run(self, *args, **kwargs):
            raise error

    result = run_native_case(Worker(), tmp_path, REVISION, framework='pytest', case='test_ok',
                             artifact_sha256='0' * 64, timeout_seconds=30)
    assert result['status'] == 'incomplete'
