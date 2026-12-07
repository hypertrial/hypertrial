import json
import subprocess
import uuid

import pytest
from fakes import pinned

from mentat.autonomy import Coordinator, default_config
from mentat.autonomy_state import Store


def git(repo, *args):
    return subprocess.check_output(['git', '-C', str(repo), *args], text=True).strip()


@pytest.fixture
def history(tmp_path):
    repo = tmp_path / 'repo'
    repo.mkdir()
    git(repo, 'init', '-q')
    git(repo, 'config', 'user.name', 'Test')
    git(repo, 'config', 'user.email', 'test@example.com')
    (repo / '.mentat').mkdir()
    (repo / '.mentat/workspace.json').write_text(json.dumps(pinned(default_config(repo))))
    (repo / 'src.py').write_text('def value(): return 1\n')
    fas = {'schema_version': 1, 'requirements': [], 'claims': [], 'surfaces': []}
    (repo / '.mentat/fas.json').write_text(json.dumps(fas))
    git(repo, 'add', '.')
    git(repo, 'commit', '-qm', 'observed source')
    old = git(repo, 'rev-parse', 'HEAD')
    blob = git(repo, 'rev-parse', f'{old}:src.py')
    yield repo, fas, old, blob


def commit(repo, message):
    git(repo, 'add', '-A')
    git(repo, 'commit', '-qm', message)
    return git(repo, 'rev-parse', 'HEAD')


def write_fas(repo, fas):
    (repo / '.mentat/fas.json').write_text(json.dumps(fas))


def context(repo, tmp_path, head, payload):
    coordinator = Coordinator(repo, Store(tmp_path / 'state/state.db'), None, None, None)
    text, _, _, _ = coordinator._source_context(head, {'payload': payload})
    return json.loads(text.split('SOURCE_CONTEXT_JSON:\n', 1)[1])


def make_draft(history, citation):
    repo, fas, old, _ = history
    fas['requirements'].append({'id': str(uuid.uuid4()), 'statement': 'Observed',
                                'citations': [citation]})
    write_fas(repo, fas)
    intermediate = commit(repo, 'first unreviewed draft')
    spec = repo / 'openspec/specs/app/spec.md'
    spec.parent.mkdir(parents=True)
    spec.write_text('retry clarification\n')
    head = commit(repo, 'correction')
    return old, intermediate, head


def review_payload(base, observed):
    return {'kind': 'review_spec', 'targetfiles': [], 'proposal': {
        'parent': base, 'observed_source_revision': observed}}


@pytest.mark.parametrize('citation_format', ['source', 'revision'])
def test_retained_citation_exposes_candidate_bound_git_evidence(history, tmp_path, citation_format):
    repo, _, old, blob = history
    citation = {'path': 'src.py#L1'}
    citation.update({'source': f'task input revision {old}'} if citation_format == 'source'
                    else {'revision': old})
    base, observed, head = make_draft(history, citation)
    payloads = [review_payload(base, observed), review_payload(base, observed),
                {'kind': 'generate_spec', 'targetfiles': [], 'review_base': base}]
    for payload in payloads:
        result = context(repo, tmp_path, head, payload)
        assert result['files']['src.py'] == 'def value(): return 1\n'
        if payload['kind'] == 'review_spec':
            assert result['observed_source_revision'] == observed
            assert 'src.py' not in result['source_changes_since_observation']
        evidence = result['cited_source_continuity']
        item = next(item for item in evidence if item['path'] == 'src.py')
        assert item['cited_revision'] == old
        assert item['candidate_revision'] == head
        assert item['ancestor'] is True
        assert item['status'] == 'unchanged'
        assert item['cited_blob'] == item['candidate_blob'] == blob
        assert item['cited_mode'] == item['candidate_mode'] == '100644'


@pytest.mark.parametrize('change', ['content', 'mode', 'symlink', 'deleted'])
def test_source_drift_never_reports_unchanged(history, tmp_path, change):
    repo, _, old, _ = history
    base, observed, _ = make_draft(history, {'path': 'src.py', 'revision': old})
    source = repo / 'src.py'
    if change == 'content':
        source.write_text('def value(): return 2\n')
    elif change == 'mode':
        source.chmod(0o755)
    elif change == 'symlink':
        source.unlink()
        source.symlink_to('.mentat/workspace.json')
    else:
        source.unlink()
    head = commit(repo, change)
    try:
        result = context(repo, tmp_path, head, review_payload(base, observed))
    except (ValueError, OSError):
        return
    evidence = result['cited_source_continuity']
    assert evidence and all(item['status'] != 'unchanged' for item in evidence)


@pytest.mark.parametrize('invalid', ['unknown', 'malformed', 'conflict', 'nonancestor', 'unsafe'])
def test_invalid_provenance_never_reports_unchanged(history, tmp_path, invalid):
    repo, _, old, _ = history
    citation = {'path': 'src.py', 'revision': old}
    if invalid == 'unknown':
        citation['revision'] = 'f' * 40
    elif invalid == 'malformed':
        citation['revision'] = 'HEAD'
    elif invalid == 'conflict':
        citation['source'] = f'task input revision {"f" * 40}'
    elif invalid == 'unsafe':
        citation['path'] = '../outside.py'
    else:
        (repo / 'other.py').write_text('other branch\n')
        citation['revision'] = commit(repo, 'unrelated branch')
        git(repo, 'checkout', '-q', '--detach', old)
    base, observed, head = make_draft(history, citation)
    try:
        result = context(repo, tmp_path, head, review_payload(base, observed))
    except (ValueError, OSError):
        return
    assert result['cited_source_continuity']
    assert all(item['status'] != 'unchanged' for item in result['cited_source_continuity'])


def test_legacy_and_external_citations_do_not_create_git_evidence(history, tmp_path):
    repo, fas, old, _ = history
    fas['requirements'].append({'id': str(uuid.uuid4()), 'citations': [
        'src.py:1', {'path': 'src.py', 'source': 'observed baseline'},
        {'url': 'https://example.com/spec', 'revision': old}]})
    write_fas(repo, fas)
    head = commit(repo, 'legacy citations')
    result = context(repo, tmp_path, head, review_payload(old, old))
    assert result['files']['src.py'] == 'def value(): return 1\n'
    assert 'https://example.com/spec' not in result['files']
    assert not any(item['status'] == 'unchanged' for item in result.get('cited_source_continuity', []))


def test_continuity_metadata_count_is_bounded(history, tmp_path):
    repo, fas, old, _ = history
    for i in range(65):
        (repo / f'source{i}.py').write_text('source\n')
    base = commit(repo, 'source inventory')
    fas['requirements'].append({'id': str(uuid.uuid4()), 'citations': [
        {'path': f'source{i}.py', 'revision': base} for i in range(65)]})
    write_fas(repo, fas)
    head = commit(repo, 'too many references')
    with pytest.raises(ValueError, match='capacity|limit|exceed'):
        context(repo, tmp_path, head, review_payload(base, base))


def test_actual_reviewers_receive_retained_citation_on_retry(tmp_path):
    from test_autonomy import Agent, run
    from test_autonomy import git as test_git
    from test_autonomy import repo as repo_fixture

    repo = repo_fixture.__wrapped__(tmp_path)
    captured = []
    corrections = []

    class RetryAgent(Agent):
        def run(self, repo, job, output, *, timeout_seconds):
            payload = job['payload']
            if payload['kind'] == 'generate_spec' and payload.get('round') == 1:
                corrections.append(json.loads(payload['prompt'].split('SOURCE_CONTEXT_JSON:\n', 1)[1]))
                spec = repo / 'openspec/specs/application/spec.md'
                spec.write_text(spec.read_text() + '\nClarification\n')
                return {'status': 'succeeded', 'session_id': job['id'], 'result': {
                    'decision': 'accept', 'summary': 'revised', 'findings': [],
                    'verification_requests': []}}
            result = super().run(repo, job, output, timeout_seconds=timeout_seconds)
            if payload['kind'] == 'generate_spec':
                source_revision = test_git(repo, 'rev-parse', 'HEAD')
                fas_path = repo / '.mentat/fas.json'
                fas = json.loads(fas_path.read_text())
                fas['requirements'][0]['citations'] = [
                    {'path': 'src.py', 'source': f'task input revision {source_revision}'}]
                fas_path.write_text(json.dumps(fas))
            elif payload['kind'] == 'review_spec':
                captured.append((job['id'], payload, json.loads(payload['prompt'].split('SOURCE_CONTEXT_JSON:\n', 1)[1])))
                if payload['proposal'].get('round') == 0:
                    result['result']['decision'] = 'revise'
                    result['result']['findings'] = [{'summary': 'Clarify'}]
            return result

    snapshot, _, _ = run(repo, tmp_path, agent=RetryAgent())
    retry = [(job_id, data) for job_id, payload, data in captured if payload['proposal'].get('round') == 1]
    assert len(retry) == 2, snapshot
    assert len(corrections) == 1
    for data in [corrections[0], *(data for _, data in retry)]:
        item = next(item for item in data['cited_source_continuity'] if item['path'] == 'src.py')
        assert item['status'] == 'unchanged'
        assert item['cited_revision'] == snapshot['session']['base']
        assert item['candidate_revision'] == data['revision']
        assert data['files']['src.py'] == 'def value(): return 1\n'
    assert len({job_id for job_id, _ in retry}) == 2


def test_refresh_includes_citations_from_unchanged_mapped_records(history, tmp_path):
    repo, fas, _, _ = history
    (repo / 'requirement_source.py').write_text('requirement source\n')
    (repo / 'claim_source.py').write_text('claim source\n')
    cited = commit(repo, 'cited sources')
    requirement_id = str(uuid.uuid4())
    fas['requirements'].append({
        'id': requirement_id,
        'citations': [{'path': 'requirement_source.py', 'revision': cited}],
    })
    fas['claims'].append({
        'id': str(uuid.uuid4()),
        'requirement_ids': [requirement_id],
        'revision': {'evidence': [{'path': 'claim_source.py',
                                  'source': f'task input revision {cited}'}]},
    })
    fas['surfaces'].append({'path': 'src.py', 'status': 'mapped',
                            'requirement_ids': [requirement_id]})
    write_fas(repo, fas)
    base = commit(repo, 'existing mapping')
    (repo / 'src.py').write_text('def value(): return 2\n')
    head = commit(repo, 'refresh mapped source')
    payload = review_payload(base, base)
    payload['correspondence_refresh'] = {'checkpoint': base, 'source_paths': ['src.py']}
    result = context(repo, tmp_path, head, payload)
    descriptors = {item['path']: item for item in result['cited_source_continuity']}
    for path in ['requirement_source.py', 'claim_source.py']:
        item = descriptors[path]
        assert item['cited_revision'] == cited
        assert item['candidate_revision'] == head
        assert item['status'] == 'unchanged'
        assert item['ancestor'] is True
        assert result['files'][path] == (repo / path).read_text()


def test_rejected_surface_note_is_corrected_to_single_current_observation(tmp_path):
    from copy import deepcopy

    from test_autonomy import Agent, _valid_publication_spec, run
    from test_autonomy import repo as repo_fixture

    repo = repo_fixture.__wrapped__(tmp_path)
    _valid_publication_spec(repo)
    fas_path = repo / '.mentat/fas.json'
    fas = json.loads(fas_path.read_text())
    requirement_id = fas['requirements'][0]['id']
    unrelated_claim = {'id': str(uuid.uuid4()), 'requirement_ids': [fas['requirements'][1]['id']],
                       'statement': 'Unrelated observation', 'assumptions': [],
                       'status': 'unattempted'}
    fas['claims'].append(unrelated_claim)
    fas_path.write_text(json.dumps(fas))
    base = commit(repo, 'existing records')
    git(repo, 'update-ref', 'refs/remotes/origin/main', base)
    baseline = deepcopy(fas)
    calls = []
    correction_inputs = []

    class SurfaceCorrectionAgent(Agent):
        def run(self, repo, job, output, *, timeout_seconds):
            payload = job['payload']
            kind = payload['kind']
            data = json.loads(payload['prompt'].split('SOURCE_CONTEXT_JSON:\n', 1)[1])
            if kind == 'generate_spec':
                prompt = payload['prompt']
                assert 'cite exactly one task input revision' in prompt
                assert 'Do not add a retrospective claim' in prompt
                current = json.loads((repo / '.mentat/fas.json').read_text())
                surface = next(row for row in current['surfaces'] if row['path'] == 'src.py')
                task_input = git(repo, 'rev-parse', 'HEAD')
                if payload.get('round') == 1:
                    correction_inputs.append((task_input, deepcopy(current), data))
                    surface['note'] = f'At task input revision {task_input}, value returns 1.'
                else:
                    surface.update(status='mapped', requirement_ids=[requirement_id],
                                   note=f'At task input revision {task_input}, value returns 3.')
                (repo / '.mentat/fas.json').write_text(json.dumps(current))
                return {'status': 'succeeded', 'session_id': job['id'], 'result': {
                    'decision': 'accept', 'summary': 'Observed source', 'findings': [],
                    'verification_requests': []}}
            result = super().run(repo, job, output, timeout_seconds=timeout_seconds)
            if kind == 'review_spec':
                calls.append((job['id'], payload, data))
                if payload['proposal'].get('round') == 0:
                    result['result']['decision'] = 'revise'
                    result['result']['findings'] = [{'summary': 'Source returns 1, not 3.'}]
            return result

    snapshot, _, _ = run(repo, tmp_path, agent=SurfaceCorrectionAgent())
    initial = [(job_id, payload, data) for job_id, payload, data in calls
               if payload['proposal'].get('round') == 0]
    final = [(job_id, payload, data) for job_id, payload, data in calls
             if payload['proposal'].get('round') == 1]
    assert len(initial) == len(final) == 2, snapshot
    assert len({row[0] for row in final}) == 2
    assert len(correction_inputs) == 1
    observed, rejected_fas, generator_context = correction_inputs[0]
    rejected_head = initial[0][1]['proposal']['head']
    assert observed == rejected_head == generator_context['revision']
    rejected = json.loads(git(repo, 'show', f'{rejected_head}:.mentat/fas.json'))
    rejected_surface = next(row for row in rejected['surfaces'] if row['path'] == 'src.py')
    assert rejected_surface['note'].endswith('value returns 3.')
    assert rejected_fas == rejected
    source_blob = git(repo, 'rev-parse', f'{observed}:src.py')
    for _, payload, data in final:
        candidate = payload['proposal']['head']
        assert data['revision'] == data['proposal_head'] == candidate
        assert data['observed_source_revision'] == observed
        assert data['proposal_base'] == base
        assert data['files']['src.py'] == 'def value(): return 1\n'
        current = json.loads(data['files']['.mentat/fas.json'])
        surface = next(row for row in current['surfaces'] if row['path'] == 'src.py')
        assert surface['note'] == f'At task input revision {observed}, value returns 1.'
        assert surface['note'].count('task input revision') == 1
        assert surface['requirement_ids'] == [requirement_id]
        assert current['requirements'] == baseline['requirements']
        assert current['claims'] == baseline['claims']
        assert [row for row in current['surfaces'] if row['path'] != 'src.py'] == [
            row for row in baseline['surfaces'] if row['path'] != 'src.py']
        assert 'value returns 1.' in data['proposal_diff']
        assert 'value returns 3.' not in data['proposal_diff']
        item = next(row for row in data['cited_source_continuity'] if row['path'] == 'src.py')
        assert item['status'] == 'unchanged' and item['ancestor'] is True
        assert item['cited_revision'] == observed and item['candidate_revision'] == candidate
        assert item['cited_blob'] == item['candidate_blob'] == source_blob
        assert item['cited_mode'] == item['candidate_mode'] == '100644'


def test_surface_note_with_two_real_ancestor_revisions_remains_unverified(history, tmp_path):
    repo, fas, base, _ = history
    fas['surfaces'].append({'path': 'src.py', 'status': 'mapped', 'requirement_ids': [],
                            'note': f'At task input revision {base}, value returns 3.'})
    write_fas(repo, fas)
    rejected = commit(repo, 'rejected overbroad note')
    fas['surfaces'][0]['note'] = (
        f'At task input revision {rejected}, value returns 1; '
        f'the prior note at task input revision {base} was incorrect.'
    )
    write_fas(repo, fas)
    head = commit(repo, 'ambiguous retrospective correction')
    data = context(repo, tmp_path, head, review_payload(base, rejected))
    assert data['files']['src.py'] == 'def value(): return 1\n'
    item = next(row for row in data['cited_source_continuity'] if row['path'] == 'src.py')
    assert item['status'] == 'unverified'
    assert item['cited_revision'] is None
    assert item['ancestor'] is None


def _cite_spec_then_correct(repo, fas, old, text_at_cite, text_at_head):
    spec = repo / 'openspec/specs/app/spec.md'
    spec.parent.mkdir(parents=True)
    spec.write_bytes(text_at_cite if isinstance(text_at_cite, bytes) else text_at_cite.encode())
    cited = commit(repo, 'spec at intermediate draft')
    fas['requirements'].append({'id': str(uuid.uuid4()), 'statement': 'Observed', 'citations': [
        {'path': 'openspec/specs/app/spec.md', 'revision': cited}]})
    write_fas(repo, fas)
    intermediate = commit(repo, 'first unreviewed draft')
    spec.write_text(text_at_head)
    head = commit(repo, 'correction')
    return cited, intermediate, head


def test_changed_cited_spec_carries_its_text_at_cited_revision(history, tmp_path):
    repo, fas, old, _ = history
    cited, intermediate, head = _cite_spec_then_correct(
        repo, fas, old, 'intermediate requirement\n', 'corrected requirement\n')
    data = context(repo, tmp_path, head, review_payload(old, intermediate))
    assert data['files']['openspec/specs/app/spec.md'] == 'corrected requirement\n'
    item = next(row for row in data['cited_source_continuity'] if row['path'] == 'openspec/specs/app/spec.md')
    assert item['cited_revision'] == cited
    assert item['status'] == 'changed' and item['ancestor'] is True
    assert item['cited_content'] == 'intermediate requirement\n'


def test_cited_spec_over_byte_cap_is_unverified_without_failing(history, tmp_path):
    repo, fas, old, _ = history
    cited, intermediate, head = _cite_spec_then_correct(
        repo, fas, old, 'x' * 240_001, 'corrected requirement\n')
    data = context(repo, tmp_path, head, review_payload(old, intermediate))
    item = next(row for row in data['cited_source_continuity'] if row['path'] == 'openspec/specs/app/spec.md')
    assert item['cited_revision'] == cited
    assert item['status'] == 'unverified'
    assert 'cited_content' not in item
    assert item['reason'] == 'cited content exceeds 240000-byte limit'


def _cited_row(data, path):
    return next(row for row in data['cited_source_continuity'] if row['path'] == path)


def test_cited_spec_at_exact_byte_cap_is_attached(history, tmp_path):
    repo, fas, old, _ = history
    _, intermediate, head = _cite_spec_then_correct(repo, fas, old, 'y' * 240_000, 'corrected requirement\n')
    item = _cited_row(context(repo, tmp_path, head, review_payload(old, intermediate)),
                      'openspec/specs/app/spec.md')
    assert item['status'] == 'changed'
    assert item['cited_content'] == 'y' * 240_000


def test_cited_spec_that_is_not_utf8_is_unverified_without_failing(history, tmp_path):
    repo, fas, old, _ = history
    _, intermediate, head = _cite_spec_then_correct(repo, fas, old, b'\xff\xfe binary', 'corrected requirement\n')
    item = _cited_row(context(repo, tmp_path, head, review_payload(old, intermediate)),
                      'openspec/specs/app/spec.md')
    assert item['status'] == 'unverified'
    assert item['reason'] == 'cited content unavailable'
    assert 'cited_content' not in item


def test_cited_content_is_limited_to_spec_review_kinds(history, tmp_path):
    from pathlib import Path

    from mentat.autonomy_spec_scope import attach_cited_content

    repo, fas, old, _ = history
    _, intermediate, head = _cite_spec_then_correct(repo, fas, old, 'intermediate requirement\n', 'corrected\n')
    generated = context(repo, tmp_path, head, {'kind': 'generate_spec', 'targetfiles': [], 'review_base': old})
    item = _cited_row(generated, 'openspec/specs/app/spec.md')
    assert item['status'] == 'changed' and 'cited_content' not in item
    for kind in ('review_final', 'review_verification'):
        rows = [{'path': 'openspec/specs/app/spec.md', 'cited_revision': intermediate, 'status': 'changed',
                 'ancestor': True}]
        attach_cited_content(Path(repo), rows, {'kind': kind}, 490_000)
        assert 'cited_content' not in rows[0]
    rows = [{'path': 'openspec/specs/app/spec.md', 'cited_revision': intermediate, 'status': 'changed',
             'ancestor': True}]
    attach_cited_content(Path(repo), rows, {'kind': 'review_final_source'}, 490_000)
    assert rows[0]['cited_content'] == 'intermediate requirement\n'


def test_final_source_context_carries_changed_cited_spec_text(history, tmp_path):
    repo, fas, old, _ = history
    cited, _, head = _cite_spec_then_correct(repo, fas, old, 'intermediate requirement\n', 'corrected\n')
    record = fas['requirements'][-1]
    record['citations'].append('src.py')
    batch = {'id': 'batch', 'obligations': [
        {'path': 'src.py', 'mode': 'current-source', 'base_surface': None, 'current_surface': None}],
        'records': {'base': {'requirements': [], 'claims': []},
                    'current': {'requirements': [record], 'claims': []}}}
    data = context(repo, tmp_path, head, {'kind': 'review_final_source', 'targetfiles': ['src.py'],
                                          'proposal': {'parent': old}, 'source_batch': batch})
    item = _cited_row(data, 'openspec/specs/app/spec.md')
    assert item['cited_revision'] == cited and item['status'] == 'changed'
    assert item['cited_content'] == 'intermediate requirement\n'


def test_cited_fas_is_never_attached_as_cited_content(history, tmp_path):
    repo, fas, old, _ = history
    fas['requirements'].append({'id': str(uuid.uuid4()), 'statement': 'Observed', 'citations': [
        {'path': '.mentat/fas.json', 'revision': old}]})
    write_fas(repo, fas)
    intermediate = commit(repo, 'draft citing the FAS')
    fas['requirements'][0]['statement'] = 'Observed and corrected'
    write_fas(repo, fas)
    head = commit(repo, 'correction')
    item = _cited_row(context(repo, tmp_path, head, review_payload(old, intermediate)), '.mentat/fas.json')
    assert item['status'] == 'changed' and item['ancestor'] is True
    assert 'cited_content' not in item


def test_cited_content_over_context_budget_is_dropped_not_raised(history, tmp_path):
    repo, fas, old, _ = history
    paths = [f'openspec/specs/app{index}/spec.md' for index in range(3)]
    for path in paths:
        (repo / path).parent.mkdir(parents=True)
        (repo / path).write_text('x' * 240_000)
    cited = commit(repo, 'large cited specs')
    fas['requirements'].append({'id': str(uuid.uuid4()), 'statement': 'Observed', 'citations': [
        {'path': path, 'revision': cited} for path in paths]})
    write_fas(repo, fas)
    intermediate = commit(repo, 'intermediate draft')
    for path in paths:
        (repo / path).write_text('corrected\n')
    head = commit(repo, 'correction')
    data = context(repo, tmp_path, head, review_payload(old, intermediate))
    rows = [_cited_row(data, path) for path in paths]
    dropped = [row for row in rows if row['status'] == 'unverified']
    assert dropped and all(row['reason'] == 'context budget exhausted' and 'cited_content' not in row
                           for row in dropped)
    assert all(row.get('cited_content') == 'x' * 240_000 for row in rows if row['status'] == 'changed')
    assert len(json.dumps(data['cited_source_continuity'])) < 490_000


def _cite_fas_record_then_correct(repo, fas, text_at_cite=None):
    rid = str(uuid.uuid4())
    fas.update(requirements=[{'id': rid, 'statement': 'predecessor statement', 'citations': []}],
               surfaces=[{'path': 'src.py', 'status': 'unexamined', 'requirement_ids': []}])
    (repo / '.mentat/fas.json').write_text(text_at_cite if text_at_cite is not None else json.dumps(fas))
    cited = commit(repo, 'predecessor FAS')
    fas['requirements'][0]['citations'] = [{'path': '.mentat/fas.json', 'revision': cited}]
    write_fas(repo, fas)
    intermediate = commit(repo, 'first unreviewed draft')
    fas['requirements'][0]['statement'] = 'corrected statement'
    write_fas(repo, fas)
    head = commit(repo, 'correction')
    return rid, cited, intermediate, head


def test_changed_cited_fas_carries_predecessor_records_for_review(history, tmp_path):
    repo, fas, old, _ = history
    rid, cited, intermediate, head = _cite_fas_record_then_correct(repo, fas)
    item = _cited_row(context(repo, tmp_path, head, review_payload(old, intermediate)), '.mentat/fas.json')
    assert item['cited_revision'] == cited and item['status'] == 'changed' and item['ancestor'] is True
    assert item['cited_records'] == {'requirements': [
        {'id': rid, 'statement': 'predecessor statement', 'citations': []}], 'claims': []}
    assert 'surfaces' not in item['cited_records'] and 'cited_content' not in item


def test_cited_fas_is_not_attached_outside_review_spec(history, tmp_path):
    from pathlib import Path

    from mentat.autonomy_spec_scope import attach_cited_content

    repo, fas, old, _ = history
    _, _, intermediate, head = _cite_fas_record_then_correct(repo, fas)
    generated = context(repo, tmp_path, head, {'kind': 'generate_spec', 'targetfiles': [], 'review_base': old})
    assert 'cited_records' not in _cited_row(generated, '.mentat/fas.json')
    rows = [{'path': '.mentat/fas.json', 'cited_revision': intermediate, 'status': 'changed', 'ancestor': True}]
    attach_cited_content(Path(repo), rows, {'kind': 'review_final'}, 490_000)
    assert 'cited_records' not in rows[0]


def test_cited_fas_with_invalid_json_is_unverified_without_failing(history, tmp_path):
    repo, fas, old, _ = history
    _, _, intermediate, head = _cite_fas_record_then_correct(repo, fas, '{not json')
    item = _cited_row(context(repo, tmp_path, head, review_payload(old, intermediate)), '.mentat/fas.json')
    assert item['status'] == 'unverified' and item['reason'] == 'cited content unavailable'
    assert 'cited_records' not in item


def test_cited_fas_over_artifact_bound_is_unverified_without_parse(history, tmp_path):
    from mentat.autonomy_spec_scope import cited_records

    repo, fas, old, _ = history
    big = json.dumps({'schema_version': 1, 'requirements': [{'id': 'x', 'statement': 'r' * 1_000_000}],
                      'claims': [], 'surfaces': []})
    _, _, intermediate, head = _cite_fas_record_then_correct(repo, fas, big)
    item = _cited_row(context(repo, tmp_path, head, review_payload(old, intermediate)), '.mentat/fas.json')
    assert item['status'] == 'unverified' and item['reason'].startswith('source continuity unavailable')
    assert 'cited_records' not in item
    # The raw bound is checked before json.loads: this is not valid JSON, yet the error is the size bound.
    with pytest.raises(ValueError, match='oversized'):
        cited_records(b' ' * 1_000_001)


def test_cited_fas_records_over_byte_cap_are_unverified(history, tmp_path):
    repo, fas, old, _ = history
    text = json.dumps({'schema_version': 1, 'requirements': [{'id': 'x', 'statement': 'r' * 240_000}],
                       'claims': [], 'surfaces': []})
    _, _, intermediate, head = _cite_fas_record_then_correct(repo, fas, text)
    item = _cited_row(context(repo, tmp_path, head, review_payload(old, intermediate)), '.mentat/fas.json')
    assert item['status'] == 'unverified'
    assert item['reason'] == 'cited content exceeds 240000-byte limit'
    assert 'cited_records' not in item


@pytest.mark.parametrize('body', [
    {'requirements': ['x'], 'claims': []},
    {'requirements': [], 'claims': [1]},
    {'requirements': 'nope', 'claims': []},
    {'requirements': []},
    ['not', 'an', 'object'],
])
def test_cited_fas_with_non_record_shape_is_unverified(history, tmp_path, body):
    repo, fas, old, _ = history
    _, _, intermediate, head = _cite_fas_record_then_correct(repo, fas, json.dumps(body))
    item = _cited_row(context(repo, tmp_path, head, review_payload(old, intermediate)), '.mentat/fas.json')
    assert item['status'] == 'unverified' and item['reason'] == 'cited content unavailable'
    assert 'cited_records' not in item


def test_cited_records_over_context_budget_are_dropped_not_raised(history):
    from pathlib import Path

    from mentat.autonomy_spec_scope import attach_cited_content

    repo, fas, old, _ = history
    fas['requirements'] = [{'id': str(uuid.uuid4()), 'statement': 'r' * 200_000, 'citations': []}]
    write_fas(repo, fas)
    cited = commit(repo, 'large predecessor FAS')

    def row():
        return {'path': '.mentat/fas.json', 'cited_revision': cited, 'status': 'changed', 'ancestor': True}

    attached = [row()]
    attach_cited_content(Path(repo), attached, {'kind': 'review_spec'}, 490_000)
    assert 'cited_records' in attached[0]
    dropped = [row()]
    attach_cited_content(Path(repo), dropped, {'kind': 'review_spec'}, 100_000)
    assert 'cited_records' not in dropped[0]
    assert dropped[0]['status'] == 'unverified' and dropped[0]['reason'] == 'context budget exhausted'


def test_budget_drops_largest_cited_entry_first(history):
    from pathlib import Path

    from mentat.autonomy_spec_scope import attach_cited_content

    repo, fas, old, _ = history
    spec = repo / 'openspec/specs/app/spec.md'
    spec.parent.mkdir(parents=True)
    spec.write_text('a' * 1000)
    fas['requirements'] = [{'id': str(uuid.uuid4()), 'statement': 'r' * 5000, 'citations': []}]
    write_fas(repo, fas)
    cited = commit(repo, 'cited spec and FAS')

    def rows():
        return [{'path': 'openspec/specs/app/spec.md', 'cited_revision': cited, 'status': 'changed', 'ancestor': True},
                {'path': '.mentat/fas.json', 'cited_revision': cited, 'status': 'changed', 'ancestor': True}]

    full = rows()
    attach_cited_content(Path(repo), full, {'kind': 'review_spec'}, 490_000)
    total = len(json.dumps(full, ensure_ascii=True))
    squeezed = rows()
    attach_cited_content(Path(repo), squeezed, {'kind': 'review_spec'}, total - 1)
    assert squeezed[0]['cited_content'] == 'a' * 1000
    assert 'cited_records' not in squeezed[1]
    assert squeezed[1]['status'] == 'unverified' and squeezed[1]['reason'] == 'context budget exhausted'


def _fas_nested_inside_requirement(depth_below_requirement):
    """A cited FAS whose only requirement holds that many lists, each nested in the previous one."""
    nest = '[' * depth_below_requirement + ']' * depth_below_requirement
    return ('{"schema_version": 1, "requirements": [{"id": "x", "statement": "s", "deep": ' + nest
            + '}], "claims": [], "surfaces": []}')


# Stack depth shifts the failing window (about 9960-9970 under pytest, 9994 in a bare interpreter).
@pytest.mark.parametrize('depth_below', range(9950, 10000, 3))
def test_cited_fas_nested_beyond_recursion_depth_is_unverified_without_raising(history, tmp_path, depth_below):
    from pathlib import Path

    from mentat.autonomy_spec_scope import attach_cited_content

    repo, fas, old, _ = history
    (repo / '.mentat/fas.json').write_text(_fas_nested_inside_requirement(depth_below))
    cited = commit(repo, f'deeply nested predecessor FAS {depth_below}')
    rows = [{'path': '.mentat/fas.json', 'cited_revision': cited, 'status': 'changed', 'ancestor': True}]
    attach_cited_content(Path(repo), rows, {'kind': 'review_spec'}, 490_000)
    assert rows[0]['status'] == 'unverified' and rows[0]['reason'] == 'cited content unavailable'
    assert 'cited_records' not in rows[0]


def test_cited_fas_nesting_bound_is_enforced_exactly(history, tmp_path):
    from pathlib import Path

    from mentat.autonomy_spec_scope import CITED_RECORD_DEPTH, attach_cited_content

    repo, fas, old, _ = history
    # The requirement dict sits at depth 3 (records, requirements list, requirement); each extra list adds one.
    inner = CITED_RECORD_DEPTH - 3
    for depth_below, accepted in ((inner, True), (inner + 1, False)):
        (repo / '.mentat/fas.json').write_text(_fas_nested_inside_requirement(depth_below))
        cited = commit(repo, f'FAS nested {depth_below}')
        rows = [{'path': '.mentat/fas.json', 'cited_revision': cited, 'status': 'changed', 'ancestor': True}]
        attach_cited_content(Path(repo), rows, {'kind': 'review_spec'}, 490_000)
        assert ('cited_records' in rows[0]) is accepted, depth_below
        if not accepted:
            assert rows[0]['status'] == 'unverified' and rows[0]['reason'] == 'cited content unavailable'


def test_final_source_context_carries_changed_cited_fas_records(history, tmp_path):
    repo, fas, old, _ = history
    rid, cited, intermediate, head = _cite_fas_record_then_correct(repo, fas)
    record = dict(fas['requirements'][0], citations=[{'path': '.mentat/fas.json', 'revision': cited}, 'src.py'])
    batch = {'id': 'batch', 'obligations': [
        {'path': 'src.py', 'mode': 'current-source', 'base_surface': None, 'current_surface': None}],
        'records': {'base': {'requirements': [], 'claims': []},
                    'current': {'requirements': [record], 'claims': []}}}
    data = context(repo, tmp_path, head, {'kind': 'review_final_source', 'targetfiles': ['src.py'],
                                          'proposal': {'parent': old}, 'source_batch': batch})
    item = _cited_row(data, '.mentat/fas.json')
    assert item['cited_revision'] == cited and item['status'] == 'changed' and item['ancestor'] is True
    assert item['cited_records'] == {'requirements': [
        {'id': rid, 'statement': 'predecessor statement', 'citations': []}], 'claims': []}
    assert 'cited_content' not in item


def test_large_source_batch_sheds_cited_spec_instead_of_exceeding_context(history, tmp_path):
    repo, fas, old, _ = history
    (repo / 'big.py').write_text('# large source\n' + 'b' * 200_000)
    parent = commit(repo, 'large source base')
    cited, intermediate, head = _cite_spec_then_correct(repo, fas, parent, 'y' * 240_000, 'corrected requirement\n')
    record = dict(fas['requirements'][-1], statement='r' * 150_000,
                  citations=[fas['requirements'][-1]['citations'][0], 'big.py'])
    batch = {'id': 'batch', 'obligations': [
        {'path': 'big.py', 'mode': 'current-source', 'base_surface': None, 'current_surface': None}],
        'records': {'base': {'requirements': [], 'claims': []},
                    'current': {'requirements': [record], 'claims': []}}}
    data = context(repo, tmp_path, head, {'kind': 'review_final_source', 'targetfiles': ['big.py'],
                                          'proposal': {'parent': parent}, 'source_batch': batch})
    item = _cited_row(data, 'openspec/specs/app/spec.md')
    assert item['status'] == 'unverified' and item['reason'] == 'context budget exhausted'
    assert 'cited_content' not in item
    assert len(json.dumps(data, ensure_ascii=True)) <= 500_000




def _cite_in_spec(repo, *citations, text=''):
    spec = repo / 'openspec/specs/app/spec.md'
    spec.parent.mkdir(parents=True, exist_ok=True)
    spec.write_text('Observed behaviour.\n' + text + ''.join(f'- `{json.dumps(c)}`\n' for c in citations))
    return commit(repo, 'spec cites source')


# Without targetfiles every candidate path is eligible for the optional pass, as in an ordinary spec review.
def _eligible(base, observed=None):
    return {'kind': 'review_spec', 'proposal': {'parent': base, 'observed_source_revision': observed}}


def test_document_citation_at_unchanged_ancestor_reports_unchanged(history, tmp_path):
    repo, _, old, blob = history
    head = _cite_in_spec(repo, {'path': 'src.py', 'revision': old, 'source': 'value function'})
    result = context(repo, tmp_path, head, _eligible(old, old))
    item = _cited_row(result, 'src.py')
    assert item['cited_revision'] == old and item['candidate_revision'] == head
    assert item['status'] == 'unchanged' and item['ancestor'] is True
    assert item['cited_blob'] == item['candidate_blob'] == blob
    assert result['files']['src.py'] == 'def value(): return 1\n'


def test_unchanged_document_citation_is_not_forced_into_context(history, tmp_path):
    repo, _, _, _ = history
    (repo / 'big.md').write_text('x' * 70_000)
    base = commit(repo, 'large source')
    head = _cite_in_spec(repo, {'path': 'big.md', 'revision': base})
    result = context(repo, tmp_path, head, _eligible(base, base))
    item = _cited_row(result, 'big.md')
    assert item['status'] == 'unverified' and item['ancestor'] is True
    assert item['reason'] == 'endpoints identical; candidate content not included'
    assert 'big.md' not in result['files']


def test_changed_document_citation_reports_changed_without_content(history, tmp_path):
    repo, _, old, _ = history
    (repo / 'src.py').write_text('def value(): return 2\n')
    base = commit(repo, 'source changed after citation')
    head = _cite_in_spec(repo, {'path': 'src.py', 'revision': old})
    item = _cited_row(context(repo, tmp_path, head, _eligible(base, base)), 'src.py')
    assert item['status'] == 'changed' and item['ancestor'] is True
    assert 'cited_content' not in item


def test_document_rows_are_unchanged_only_when_their_file_is_in_the_context(history, tmp_path):
    repo, _, old, _ = history
    for i in range(6):
        (repo / f'bulk{i}.md').write_text('b' * 60_000)
    (repo / 'big.md').write_text('x' * 70_000)
    base = commit(repo, 'sources near the budget')
    head = _cite_in_spec(repo, {'path': 'src.py', 'revision': old}, {'path': 'bulk0.md', 'revision': base},
                         {'path': 'big.md', 'revision': base})
    result = context(repo, tmp_path, head, _eligible(base, base))
    assert result['omitted']
    for row in result['cited_source_continuity']:
        if row['status'] == 'unchanged':
            assert row['path'] in result['files'], row
        if 'not included' in row.get('reason', ''):
            assert row['path'] not in result['files'], row
    assert _cited_row(result, 'bulk0.md')['status'] == 'unchanged' and 'bulk0.md' in result['files']
    assert _cited_row(result, 'big.md')['status'] == 'unverified'


def test_document_citations_do_not_change_any_other_context_key(history, tmp_path, monkeypatch):
    from mentat import autonomy_spec_scope

    repo, _, old, _ = history
    for i in range(6):
        (repo / f'bulk{i}.md').write_text('b' * 60_000)
    base = commit(repo, 'bulk sources near the budget')
    head = _cite_in_spec(repo, {'path': 'src.py', 'revision': old}, {'path': 'bulk0.md', 'revision': base},
                         {'path': 'bulk1.md', 'revision': base}, text='Observed behaviour.\n')
    with_docs = context(repo, tmp_path, head, _eligible(base, base))
    monkeypatch.setattr(autonomy_spec_scope, 'document_references', lambda *args, **kwargs: {})
    without = context(repo, tmp_path, head, _eligible(base, base))
    assert with_docs['omitted'] and [row for row in with_docs['cited_source_continuity']
                                     if row['path'] in {'src.py', 'bulk0.md', 'bulk1.md'}]
    assert set(with_docs) - {'cited_source_continuity'} == set(without) - {'cited_source_continuity'}
    for key in set(without) - {'cited_source_continuity'}:
        assert with_docs[key] == without[key], key
    assert 'cited_source_continuity' not in without


def test_document_citation_does_not_change_fas_cited_content(history, tmp_path):
    repo, fas, old, _ = history
    cited, intermediate, _ = _cite_spec_then_correct(
        repo, fas, old, 'intermediate requirement\n', 'corrected requirement\n')
    head = _cite_in_spec(repo, {'path': 'src.py', 'revision': old}, text='corrected requirement\n')
    data = context(repo, tmp_path, head, _eligible(old, intermediate))
    spec = _cited_row(data, 'openspec/specs/app/spec.md')
    assert spec['cited_revision'] == cited and spec['status'] == 'changed'
    assert spec['cited_content'] == 'intermediate requirement\n'
    document = _cited_row(data, 'src.py')
    assert document['status'] == 'unchanged' and 'cited_content' not in document


@pytest.mark.parametrize('anchor', ['', ':12'])
def test_document_citations_to_several_revisions_of_an_unchanged_file_are_each_unchanged(history, tmp_path, anchor):
    # Regression: a revised specification citing one unchanged file at two proposal revisions was reported as
    # one unverified row, and reviewers deferred on it.
    repo, _, old, blob = history
    (repo / 'other.txt').write_text('other\n')
    other = commit(repo, 'other revision')
    head = _cite_in_spec(repo, {'path': 'src.py', 'revision': old}, {'path': 'src.py' + anchor, 'revision': other})
    rows = [row for row in context(repo, tmp_path, head, _eligible(old, old))['cited_source_continuity']
            if row['path'] == 'src.py']
    assert sorted(row['cited_revision'] for row in rows) == sorted([old, other])
    assert all(row['status'] == 'unchanged' and row['cited_blob'] == row['candidate_blob'] == blob for row in rows)


def test_document_citations_to_several_revisions_report_the_one_that_changed(history, tmp_path):
    repo, _, old, _ = history
    (repo / 'src.py').write_text('def value(): return 2\n')
    later = commit(repo, 'source changed')
    head = _cite_in_spec(repo, {'path': 'src.py', 'revision': old}, {'path': 'src.py', 'revision': later})
    rows = {row['cited_revision']: row['status']
            for row in context(repo, tmp_path, head, _eligible(old, old))['cited_source_continuity']
            if row['path'] == 'src.py'}
    assert rows == {old: 'changed', later: 'unchanged'}


def test_unknown_revision_stays_unverified_beside_a_verified_revision_of_the_same_path(history, tmp_path):
    repo, _, old, _ = history
    head = _cite_in_spec(repo, {'path': 'src.py', 'revision': old}, {'path': 'src.py', 'revision': 'd' * 40})
    rows = {row['cited_revision']: row['status']
            for row in context(repo, tmp_path, head, _eligible(old, old))['cited_source_continuity']
            if row['path'] == 'src.py'}
    assert rows == {old: 'unchanged', 'd' * 40: 'unverified'}


def test_document_revision_beside_a_fas_revision_of_the_same_path_is_judged_on_its_own(history, tmp_path):
    repo, fas, old, _ = history
    fas['requirements'].append({'id': str(uuid.uuid4()), 'citations': [{'path': 'src.py', 'revision': old}]})
    write_fas(repo, fas)
    (repo / 'src.py').write_text('def value(): return 2\n')
    later = commit(repo, 'source changed and FAS cites the old revision')
    head = _cite_in_spec(repo, {'path': 'src.py', 'revision': later})
    rows = {row['cited_revision']: row['status']
            for row in context(repo, tmp_path, head, review_payload(old, old))['cited_source_continuity']
            if row['path'] == 'src.py'}
    assert rows == {old: 'changed', later: 'unchanged'}


def test_document_source_conflicting_with_revision_is_ambiguous(history, tmp_path):
    repo, _, old, _ = history
    (repo / 'other.txt').write_text('other\n')
    other = commit(repo, 'other revision')
    head = _cite_in_spec(repo, {'path': 'src.py', 'revision': old, 'source': f'task input revision {other}'})
    row = _cited_row(context(repo, tmp_path, head, _eligible(old, old)), 'src.py')
    assert row['status'] == 'unverified' and row['reason'] == 'malformed or ambiguous citation revision'


def test_document_citations_that_cannot_be_checked_are_gaps_not_failures(history, tmp_path):
    repo, _, old, _ = history
    head = _cite_in_spec(
        repo,
        {'path': '../outside.py', 'revision': old},
        {'path': 'missing.py', 'revision': old},
        {'path': 'src.py', 'revision': 'HEAD'},
        {'path': 'bad.py', 'revision': 7},
        {'path': 'example.md', 'status': 'draft'},
    )
    result = context(repo, tmp_path, head, _eligible(old, old))
    assert _cited_row(result, '../outside.py')['reason'] == 'unsafe citation path'
    assert _cited_row(result, 'missing.py')['status'] == 'unverified'
    assert _cited_row(result, 'src.py')['reason'] == 'malformed or ambiguous citation revision'
    spec_reasons = [row['reason'] for row in result['cited_source_continuity'] if row['path'] == 'openspec/specs/app/spec.md']
    assert spec_reasons == ['not a citation: missing or non-string revision']


def test_many_document_citations_do_not_raise_when_fas_citations_fit(history, tmp_path):
    repo, fas, old, _ = history
    for i in range(70):
        (repo / f'source{i}.py').write_text(f'value {i}\n')
    base = commit(repo, 'source inventory')
    fas['requirements'].append({'id': str(uuid.uuid4()), 'citations': [
        {'path': f'source{i}.py', 'revision': base} for i in range(64)]})
    write_fas(repo, fas)
    commit(repo, 'exactly the reference limit from FAS')
    head = _cite_in_spec(repo, *({'path': f'source{i}.py', 'revision': base} for i in range(70)))
    rows = context(repo, tmp_path, head, review_payload(base, base))['cited_source_continuity']
    assert {row['path'] for row in rows if row['status'] == 'unchanged'} == {f'source{i}.py' for i in range(64)}
    assert [row['reason'] for row in rows if row['path'] == 'openspec/specs/app/spec.md'] == [
        'document citations beyond the reference limit are not evaluated']


def test_document_citations_past_the_per_document_cap_are_a_gap(history, tmp_path):
    from mentat.autonomy_spec_scope import DOCUMENT_CITATION_LIMIT

    repo, _, old, _ = history
    head = _cite_in_spec(repo, *({'path': f'missing{i}.md', 'revision': old} for i in range(DOCUMENT_CITATION_LIMIT + 4)))
    result = context(repo, tmp_path, head, _eligible(old, old))
    reasons = [row['reason'] for row in result['cited_source_continuity'] if row['path'] == 'openspec/specs/app/spec.md']
    assert 'document citation limit reached; later citations are not evaluated' in reasons


def test_overflowing_document_rows_become_one_gap_in_a_real_context(history, tmp_path, monkeypatch):
    from mentat import autonomy_spec_scope

    repo, _, old, _ = history
    (repo / 'other.txt').write_text('other\n')
    other = commit(repo, 'other revision')
    head = _cite_in_spec(repo, {'path': 'src.py', 'revision': old}, {'path': 'other.txt', 'revision': other})
    payload = _eligible(old, old)
    with monkeypatch.context() as patched:
        patched.setattr(autonomy_spec_scope, 'document_references', lambda *args, **kwargs: {})
        base_size = len(json.dumps(context(repo, tmp_path, head, payload), ensure_ascii=True))
    # Two document rows (about 350 bytes each) overflow this limit, while one spec gap row (about 400 bytes) fits.
    monkeypatch.setattr(autonomy_spec_scope, 'CONTEXT_JSON_LIMIT', base_size + 600)
    rows = context(repo, tmp_path, head, payload)['cited_source_continuity']
    assert not [row for row in rows if row['path'] in {'src.py', 'other.txt'}]
    assert [row['reason'] for row in rows if row['path'] == 'openspec/specs/app/spec.md'] == [
        'document citations dropped: context budget']


def _write_spec(repo, name, citations):
    spec = repo / 'openspec/specs' / name / 'spec.md'
    spec.parent.mkdir(parents=True, exist_ok=True)
    spec.write_text('Observed behaviour.\n' + ''.join(f'- `{json.dumps(c)}`\n' for c in citations))


@pytest.mark.parametrize('first_path, first_rev, second_path, second_rev', [
    ('src.py', 'full', 'src.py#L1', 'full'),  # an anchored path normalizes to the key the first document registered
    ('src.py', 'short', 'src.py', 'shorter'),  # two malformed revisions normalize to one key
])
def test_a_later_document_citing_a_registered_key_gets_its_gap_row(history, tmp_path, monkeypatch,
                                                                   first_path, first_rev, second_path, second_rev):
    from mentat import autonomy_spec_scope

    repo, _, old, _ = history
    revisions = {'full': old, 'short': old[:12], 'shorter': old[:10]}
    payload = _eligible(old, old)
    _write_spec(repo, 'app', [{'path': f'missing{i}.md', 'revision': old} for i in range(4)]
                + [{'path': first_path, 'revision': revisions[first_rev]}])
    _write_spec(repo, 'other', [{'path': second_path, 'revision': revisions[second_rev]}])
    head = commit(repo, 'two specifications cite one file')
    with monkeypatch.context() as patched:
        patched.setattr(autonomy_spec_scope, 'document_references', lambda *args, **kwargs: {})
        without = context(repo, tmp_path, head, payload)
    base_size = len(json.dumps({key: value for key, value in without.items() if key != 'cited_source_continuity'},
                               ensure_ascii=True))
    # The five document rows (about 340 bytes each) overflow this limit; the two per-document gap rows (about 320 bytes each) fit.
    monkeypatch.setattr(autonomy_spec_scope, 'CONTEXT_JSON_LIMIT', base_size + 900)
    rows = context(repo, tmp_path, head, payload)['cited_source_continuity']
    assert [row['path'] for row in rows if row['path'].startswith('openspec/specs/')] == [
        'openspec/specs/app/spec.md', 'openspec/specs/other/spec.md']


def test_document_citations_are_checked_only_for_review_spec(history, tmp_path):
    repo, _, old, _ = history
    head = _cite_in_spec(repo, {'path': 'src.py', 'revision': old})
    for payload in ({'kind': 'generate_spec', 'targetfiles': [], 'review_base': old},
                    {'kind': 'review_fix', 'targetfiles': [], 'proposal': {'parent': old}}):
        assert not any(row['path'] == 'src.py' for row in
                       context(repo, tmp_path, head, payload).get('cited_source_continuity', []))


def test_prose_cannot_repair_an_invalid_document_citation(history, tmp_path):
    repo, _, old, _ = history
    head = _cite_in_spec(repo, {'path': 'src.py', 'revision': 'HEAD'},
                         text=f'src.py was inspected at task input revision `{old}`.\n')
    row = _cited_row(context(repo, tmp_path, head, _eligible(old, old)), 'src.py')
    assert row['status'] == 'unverified'
    assert row['reason'] == 'malformed or ambiguous citation revision'


def test_staged_citation_guard_recognizes_the_standalone_marker(history):
    from mentat.autonomy_spec_scope import staged_citation_feedback

    repo, _, revision, _ = history
    spec_path = 'openspec/specs/app/spec.md'
    spec = repo / spec_path
    spec.parent.mkdir(parents=True)
    spec.write_text(f'The log displays the subtask input revision `{revision}`.\n')
    git(repo, 'add', '--', spec_path)
    assert staged_citation_feedback(repo, [spec_path]) is None
