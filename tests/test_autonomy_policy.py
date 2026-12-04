"""Local minimum gates remain authoritative over repository proposals."""

import json

import pytest

from mentat.autonomy import default_config, state_path
from mentat.autonomy_policy import check_policy, load_policy_path, pin_policy


def test_known_repository_pins_all_minimum_gates_outside_repo(tmp_path):
    repo = tmp_path / "repo"
    (repo / "src/mentat").mkdir(parents=True)
    (repo / "scripts").mkdir()
    (repo / "src/mentat/proof_checker.py").touch()
    (repo / "scripts/verify").touch()
    config = default_config(repo)
    policy = pin_policy(repo, tmp_path / "state", config)
    path = state_path(repo, tmp_path / "state")
    assert not path.is_relative_to(repo)
    assert policy["mandatory_local_checks"] == [["scripts/verify"], ["scripts/check-autonomy-package"]]
    assert policy["mandatory_worker_checks"] == [["scripts/verify-worker"]]
    assert policy["auto_merge"] is True
    assert load_policy_path(path) == policy
    for key in ("local_checks", "worker_checks"):
        changed = {**config, key: [["true"]]}
        with pytest.raises(ValueError, match="removes a required"):
            check_policy(changed, policy)


def test_unknown_repo_cannot_grant_itself_merge_authority(tmp_path):
    repo = tmp_path / "repo"
    repo.mkdir()
    config = default_config(repo)
    assert not config["auto_merge"]
    policy = pin_policy(repo, tmp_path / "state", config)
    assert not policy["auto_merge"]
    proposed = {**config, "auto_merge": True, "local_checks": [["true"]]}
    with pytest.raises(ValueError, match="not authorized"):
        check_policy(proposed, policy)
    with pytest.raises(ValueError, match="not authorized"):
        pin_policy(repo, tmp_path / "state", proposed)


def test_policy_file_rejects_oversize_symlink_and_bad_plan(tmp_path):
    repo = tmp_path / "repo"
    repo.mkdir()
    config = default_config(repo)
    path = state_path(repo, tmp_path / "state")
    policy = pin_policy(repo, tmp_path / "state", config)
    file = path.parent / "policy.json"
    file.write_text("x" * 65537)
    with pytest.raises(ValueError):
        load_policy_path(path)
    file.unlink()
    target = tmp_path / "target"
    target.write_text(json.dumps(policy))
    file.symlink_to(target)
    with pytest.raises(ValueError):
        load_policy_path(path)
    file.unlink()
    policy["mandatory_local_checks"] = [[""]]
    file.write_text(json.dumps(policy))
    with pytest.raises(ValueError, match="invalid pinned"):
        load_policy_path(path)


def _git(repo, *args):
    import subprocess

    return subprocess.check_output(['git', '-C', str(repo), *args], text=True).strip()


def _init_repo(repo):
    repo.mkdir(parents=True, exist_ok=True)
    _git(repo, 'init', '-q')
    _git(repo, 'config', 'user.name', 'Test')
    _git(repo, 'config', 'user.email', 'test@example.invalid')


def _trial_fixture(tmp_path, monkeypatch, *, protected=True, controller_kind='clean'):
    import shutil
    from pathlib import Path

    from mentat import autonomy_policy
    from mentat.autonomy_state import Store

    executing_root = Path(autonomy_policy.__file__).resolve().parents[2]
    controller = tmp_path / 'controller'
    _init_repo(controller)
    shutil.copytree(executing_root / 'src/mentat', controller / 'src/mentat',
                    ignore=shutil.ignore_patterns('__pycache__', '*.pyc'))
    for name in ('pyproject.toml', 'uv.lock'):
        shutil.copyfile(executing_root / name, controller / name)
    if controller_kind == 'mismatched':
        path = controller / 'pyproject.toml'
        path.write_text(path.read_text() + '\n# Different packaged baseline\n')
    _git(controller, 'add', '.')
    _git(controller, 'commit', '-qm', 'controller baseline')
    controller_revision = _git(controller, 'rev-parse', 'HEAD')
    if controller_kind == 'dirty':
        path = controller / 'src/mentat/autonomy_policy.py'
        path.write_text(path.read_text() + '\n# Uncommitted controller change\n')
    if controller_kind == 'installed':
        shutil.rmtree(controller / '.git')
    monkeypatch.setattr(autonomy_policy, '__file__', str(controller / 'src/mentat/autonomy_policy.py'))
    target = tmp_path / 'target'
    _init_repo(target)
    (target / 'app.py').write_text('print("evaluated target")\n')
    config = default_config(target)
    config.update(local_checks=[], worker_checks=[['scripts/verify-worker']] if protected else [],
                  source_checks=[], auto_merge=False)
    (target / '.mentat').mkdir()
    (target / '.mentat/workspace.json').write_text(json.dumps(config))
    _git(target, 'add', '.')
    _git(target, 'commit', '-qm', 'different target baseline')
    target_revision = _git(target, 'rev-parse', 'HEAD')
    trial = {'base': target_revision, 'request_id': 'protected', 'repair_paths': ()}
    store = Store(tmp_path / 'state/state.db')
    return controller, controller_revision, target, target_revision, trial, store


@pytest.mark.parametrize('kind', ['clean', 'dirty', 'mismatched', 'installed'])
def test_local_protected_trial_binds_only_clean_executing_controller_checkout(tmp_path, monkeypatch, kind):
    from mentat.autonomy_policy import pin_local_trial_policy
    from mentat.autonomy_worker import packaged_profile_identity

    controller, revision, target, target_revision, trial, store = _trial_fixture(
        tmp_path, monkeypatch, controller_kind=kind)
    assert revision != target_revision and controller != target
    policy = pin_local_trial_policy(store, target, trial, trust_configured_checks=True)
    profile = policy['worker_profile']
    assert {key: value for key, value in profile.items() if key != 'source_revision'} == packaged_profile_identity()
    if kind == 'clean':
        assert profile['source_revision'] == revision
    else:
        assert 'source_revision' not in profile
    assert policy['auto_merge'] is False and policy['local_trial']['repair_paths'] == []


@pytest.mark.parametrize('flag', ['--assume-unchanged', '--skip-worktree'])
def test_protected_trial_refuses_hidden_dirty_controller_source(tmp_path, monkeypatch, flag):
    from mentat.autonomy_policy import pin_local_trial_policy

    controller, _, target, _, trial, store = _trial_fixture(tmp_path, monkeypatch)
    path = 'src/mentat/autonomy_snapshot.py'
    _git(controller, 'update-index', flag, path)
    source = controller / path
    source.write_text(source.read_text() + '\n# Hidden local edit\n')
    assert _git(controller, 'status', '--porcelain', '--untracked-files=no') == ''
    policy = pin_local_trial_policy(store, target, trial, trust_configured_checks=True)
    assert 'source_revision' not in policy['worker_profile']


def test_ordinary_trial_keeps_packaged_profile_even_with_clean_controller(tmp_path, monkeypatch):
    from mentat.autonomy_policy import pin_local_trial_policy
    from mentat.autonomy_worker import packaged_profile_identity

    _, _, target, _, trial, store = _trial_fixture(tmp_path, monkeypatch, protected=False)
    policy = pin_local_trial_policy(store, target, trial, trust_configured_checks=True)
    assert policy['worker_profile'] == packaged_profile_identity()


def test_existing_protected_trial_policy_is_not_silently_repinned(tmp_path, monkeypatch):
    from mentat.autonomy_policy import pin_local_trial_policy

    controller, revision, target, _, trial, store = _trial_fixture(tmp_path, monkeypatch)
    first = pin_local_trial_policy(store, target, trial, trust_configured_checks=True)
    assert first['worker_profile']['source_revision'] == revision
    before = (store.path.parent / 'policy.json').read_bytes()
    (controller / 'new-document.txt').write_text('new controller revision\n')
    _git(controller, 'add', '.')
    _git(controller, 'commit', '-qm', 'new controller revision')
    assert _git(controller, 'rev-parse', 'HEAD') != revision
    try:
        again = pin_local_trial_policy(store, target, trial, trust_configured_checks=True)
    except ValueError:
        pass
    else:
        assert again == first
        assert again['worker_profile']['source_revision'] == revision
    assert (store.path.parent / 'policy.json').read_bytes() == before


def test_existing_unavailable_checker_policy_does_not_gain_source_pin(tmp_path, monkeypatch):
    from mentat.autonomy_policy import pin_local_trial_policy

    controller, _, target, _, trial, store = _trial_fixture(tmp_path, monkeypatch, controller_kind='dirty')
    first = pin_local_trial_policy(store, target, trial, trust_configured_checks=True)
    assert 'source_revision' not in first['worker_profile']
    before = (store.path.parent / 'policy.json').read_bytes()
    _git(controller, 'checkout', '--', 'src/mentat/autonomy_policy.py')
    assert _git(controller, 'status', '--porcelain') == ''
    try:
        again = pin_local_trial_policy(store, target, trial, trust_configured_checks=True)
    except ValueError:
        pass
    else:
        assert again == first
        assert 'source_revision' not in again['worker_profile']
    assert (store.path.parent / 'policy.json').read_bytes() == before
