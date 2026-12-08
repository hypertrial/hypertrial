"""Locally pinned minimum gates; repository proposals cannot weaken authority.

This is an ordinary trusted local file, not a signed attestation or identity system.
"""

import copy
import hashlib
import json
import os
import re
import stat
import tempfile
from pathlib import Path

from . import autonomy_private_merge
from .autonomy_state import Store
from .colima import CONTEXT, RunnerError
from .project import safe_relative_path

RUNNER_LIMITS = ("cpus", "memory_mib", "pids", "work_mib", "tmp_mib")


def workspace_state_path(repo: Path, state_root: Path) -> Path:
    root = state_root.expanduser().resolve()
    if root.is_relative_to(repo.resolve()):
        raise ValueError("autonomy state must be outside the application repository")
    root.mkdir(parents=True, exist_ok=True, mode=0o700)
    return (
        root / "workspaces" / hashlib.sha256(str(repo.resolve()).encode()).hexdigest() / "state.db"
    )


def private_directory(path: Path) -> Path:
    """Create a directory only the operator can access, and refuse one that is shared."""
    path.mkdir(mode=0o700, exist_ok=True)
    info = path.lstat()
    if not stat.S_ISDIR(info.st_mode) or info.st_uid != os.getuid() or info.st_mode & 0o077:
        raise ValueError("trial state must be owned by the operator and inaccessible to other users")
    return path


def private_store(state: Path, repo: Path) -> Store:
    path = workspace_state_path(repo, state)
    root = Path(state).expanduser().resolve()
    for directory in (root, path.parent.parent, path.parent):
        private_directory(directory)
    if path.exists() or path.is_symlink():
        info = path.lstat()
        if not stat.S_ISREG(info.st_mode) or info.st_uid != os.getuid() or info.st_nlink != 1:
            raise ValueError("unsafe trial database")
    return Store(path)


def workspace_config(repo: Path, model: str) -> dict:
    local, worker = minimum_gates(repo)
    return {
        "schema_version": 2,
        "model": model,
        "reasoning_effort": "high",
        "session_seconds": 7200,
        "concurrency": 3,
        "max_attempts": 3,
        "auto_merge": bool(local or worker),
        "base_branch": "main",
        "remote": "origin",
        "local_checks": local,
        "worker_checks": worker,
        "source_checks": minimum_source_checks(repo),
        "runner": {"image": None, "cpus": 4, "memory_mib": 6144, "pids": 512, "work_mib": 3072, "tmp_mib": 1024},
        "scope": "all first-party application surfaces; trust boundaries and gaps remain explicit",
    }



def _commands(value: object) -> list[list[str]]:
    if not isinstance(value, list) or not all(
        isinstance(argv, list) and argv and all(isinstance(x, str) and x and "\0" not in x for x in argv)
        for argv in value
    ):
        raise ValueError("invalid pinned command plan")
    return value


def minimum_gates(repo: Path) -> tuple[list[list[str]], list[list[str]]]:
    if (repo / "src/mentat/proof_checker.py").is_file() and (repo / "scripts/verify").is_file():
        return [["scripts/verify"], ["scripts/check-autonomy-package"]], []
    if (repo / "verify.py").is_file() and (repo / "app.py").is_file() and (repo / "titanic.csv").is_file():
        return [[".venv/bin/python", "-B", "verify.py"]], []
    return [], []


def minimum_source_checks(repo: Path) -> list[dict]:
    if not ((repo / "src/mentat/proof_checker.py").is_file() and (repo / "scripts/verify").is_file()):
        return []
    return [{
        "path": "examples/source-proof/clamp.py", "function": "clamp",
        "inputs": {"value": "int", "lower": "int", "upper": "int"},
        "requires": "lower <= upper",
        "ensures": "lower <= result and result <= upper and ((lower <= value and value <= upper) == (result == value)) and (value >= lower or result == lower) and (value <= upper or result == upper)",
        "claim_id": "53944563-954b-5d78-a51b-7401f3eca452",
        "requirement_id": "2bcfa241-162e-5b32-8b37-79deae3acd37",
        "counterexample_cases": [{"path": "examples/source-proof/clamp_faulty.py", "function": "clamp"}],
    }]


def worker_profile(config: dict) -> dict:
    """The pinned Docker runner. A session pinned to another image or limit is stale."""
    runner = config["runner"]
    if not runner["image"]:
        raise RunnerError("No pinned image: mentat image build --pin", "build_image")
    return {"runner": "docker", "context": CONTEXT, "image_id": runner["image"],
            "limits": {key: runner[key] for key in RUNNER_LIMITS}}


def pin_policy(repo: Path, state_root: Path, config: dict, *, merge_policy: str = "github-protected", trust_configured_checks: bool = False) -> dict:
    from .autonomy import state_path, validate_source_checks
    from .autonomy_runtime import gh, git

    if merge_policy not in {"github-protected", "controller-private"}:
        raise ValueError("unsupported merge policy")
    validate_source_checks(config["source_checks"])
    path = state_path(repo, state_root).parent / "policy.json"
    path.parent.mkdir(parents=True, exist_ok=True, mode=0o700)
    if path.exists():
        policy = load_policy_path(path.with_name("state.db"))
        if trust_configured_checks:
            for required, configured in (("mandatory_local_checks", "local_checks"),
                                         ("mandatory_worker_checks", "worker_checks")):
                if any(argv not in _commands(policy[required]) for argv in _commands(config[configured])):
                    raise ValueError("configured checks are not pinned; use a new --state and session")
        check_policy(config, policy)
        current = merge_authority(policy)
        if (current["mode"] if current else "github-protected") != merge_policy:
            raise ValueError("merge authority changed; use a new --state and session")
        return policy
    local, worker = minimum_gates(repo)
    if trust_configured_checks:
        for gates, configured in ((local, config["local_checks"]), (worker, config["worker_checks"])):
            for argv in _commands(configured):
                if argv not in gates:
                    gates.append(copy.deepcopy(argv))
    policy = {
        "schema_version": 4, "repo": str(repo.resolve()),
        "mandatory_local_checks": local,
        "mandatory_worker_checks": worker,
        "mandatory_source_checks": copy.deepcopy(config["source_checks"]),
        "model": "gpt-6.1-terra", "reasoning_effort": "high",
        "auto_merge": bool(local or worker) and config["auto_merge"],
        "session_seconds": 7200, "concurrency": 3, "max_attempts": 3,
        # Ordinary runs take their review rounds from the config's max_attempts, as before.
        "review_rounds": config["max_attempts"],
        "trust": "local controller, local records and authenticated GitHub account",
        "worker_profile": worker_profile(config),
    }
    if merge_policy == "controller-private":
        name = json.loads(gh(repo, "repo", "view", "--json", "nameWithOwner"))["nameWithOwner"]
        def api(route: str) -> object:
            return json.loads(gh(repo, "api", "--hostname", "github.com", route))
        policy["merge_policy"] = autonomy_private_merge.pin_repository(repo, name, git, api)
    minimum = minimum_source_checks(repo)
    for item in minimum:
        required_cases = item["counterexample_cases"]
        if not any(
            {k: v for k, v in check.items() if k not in {"counterexample_cases", "timeout_ms"}}
            == {k: v for k, v in item.items() if k not in {"counterexample_cases", "timeout_ms"}}
            and all(case in check.get("counterexample_cases", []) for case in required_cases)
            for check in policy["mandatory_source_checks"]
        ):
            raise ValueError("repository configuration removes a required source check")
    check_policy(config, policy)
    serialized = json.dumps(policy, indent=2, allow_nan=False) + "\n"
    if len(serialized.encode()) > 65536:
        raise ValueError("local policy exceeds 64 KiB")
    # Publish the complete bounded policy atomically and never replace an existing one.
    fd, temporary = tempfile.mkstemp(dir=path.parent, prefix=".policy-")
    try:
        with os.fdopen(fd, "w") as stream:
            stream.write(serialized)
        os.link(temporary, path)
    finally:
        os.unlink(temporary)
    return policy


def load_policy_path(store_path: Path) -> dict:
    path = Path(store_path).parent / "policy.json"
    if path.is_symlink() or not path.is_file() or path.stat().st_size > 65536:
        raise ValueError("initialize a trusted local workspace policy before autonomous work")
    value = json.loads(path.read_text())
    if not isinstance(value, dict) or value.get("schema_version") != 4:
        raise ValueError("unsupported local policy; use a new --state")
    if type(value.get("review_rounds")) is not int or not 1 <= value["review_rounds"] <= 5:
        raise ValueError("invalid review rounds")
    _commands(value.get("mandatory_local_checks"))
    _commands(value.get("mandatory_worker_checks"))
    merge_authority(value)
    from .autonomy import validate_source_checks
    validate_source_checks(value.get("mandatory_source_checks"))
    return copy.deepcopy(value)


def merge_authority(policy: dict) -> dict | None:
    if "merge_policy" not in policy:
        return None
    value = autonomy_private_merge.validate_policy(policy["merge_policy"])
    if value is None:
        raise ValueError("unsupported local merge authority")
    return value


def check_policy(config: dict, policy: dict) -> None:
    if policy.get("schema_version") != 4:
        raise ValueError("unsupported local policy; use a new --state")
    merge_authority(policy)
    profile = policy.get("worker_profile")
    if (not isinstance(profile, dict) or set(profile) != {"runner", "context", "image_id", "limits"}
            or profile["runner"] != "docker" or profile["context"] != CONTEXT):
        raise ValueError("stored runner profile is not the Docker runner; start a new session")
    if profile != worker_profile(config):
        raise ValueError("runner changed; start a new session")
    descriptors = [json.dumps(check, sort_keys=True, separators=(",", ":"), allow_nan=False)
                   for check in config["source_checks"]]
    if len(descriptors) != len(set(descriptors)):
        raise ValueError("duplicate source check")
    required = policy["mandatory_source_checks"]
    proposed = iter(config["source_checks"])
    if any(not any(item == candidate for candidate in proposed) for item in required):
        raise ValueError("repository configuration removes or reorders a required source check")
    for field in ("model", "reasoning_effort"):
        if config[field] != policy[field]:
            raise ValueError("repository configuration expands pinned agent authority")
    for field in ("session_seconds", "concurrency", "max_attempts"):
        if config[field] > policy[field]:
            raise ValueError("repository configuration expands pinned resource limits")
    for key, source in (("mandatory_local_checks", "local_checks"), ("mandatory_worker_checks", "worker_checks")):
        required = _commands(policy[key])
        proposed = _commands(config[source])
        if any(argv not in proposed for argv in required):
            raise ValueError("repository configuration removes a required local gate")
    if config["auto_merge"] and not policy["auto_merge"]:
        raise ValueError("automatic merge is not authorized by the local policy")


def normalize_local_trial(local_trial: dict) -> dict:
    if not isinstance(local_trial, dict) or set(local_trial) != {"base", "request_id", "repair_paths"}:
        raise ValueError("invalid local trial identity")
    base, request_id, paths = (local_trial[k] for k in ("base", "request_id", "repair_paths"))
    if not isinstance(base, str) or not re.fullmatch(r"(?:[0-9a-f]{40}|[0-9a-f]{64})", base):
        raise ValueError("trial base must be a full commit ID")
    if not isinstance(request_id, str) or not re.fullmatch(r"[A-Za-z0-9._~-]{1,128}", request_id):
        raise ValueError("invalid trial request ID")
    if not isinstance(paths, tuple) or len(paths) > 128 or any(not isinstance(p, str) for p in paths):
        raise ValueError("invalid trial repair paths")
    if len(set(paths)) != len(paths):
        raise ValueError("duplicate trial repair path")
    for path in paths:
        safe_relative_path(path)
    return {"base": base, "request_id": request_id, "repair_paths": list(paths)}


def local_trial_config(repo: Path, head: str) -> dict:
    from .autonomy import CONFIG_PATH, default_config, load_config
    from .autonomy_runtime import git_paths

    paths = git_paths(repo, "ls-tree", "-r", "--name-only", "-z", head, "--", CONFIG_PATH)
    return load_config(repo, head) if CONFIG_PATH in paths else default_config(repo)


def prepare_local_trial_config(repo: Path, head: str, trial: dict, policy: dict) -> dict:
    from .autonomy_runtime import git

    if str(repo) != git(repo, "rev-parse", "--show-toplevel") or head != trial["base"]:
        raise ValueError("trial requires the exact clean repository base")
    if policy.get("schema_version") != 4 or policy.get("local_trial") != trial or policy.get("auto_merge") is not False:
        raise ValueError("local trial authority does not match the request")
    for key, maximum in (("session_seconds", 3600), ("max_attempts", 3)):
        if type(policy.get(key)) is not int or not 1 <= policy[key] <= maximum:
            raise ValueError("invalid trial resource limits")
    if type(policy["review_rounds"]) is not int or not 1 <= policy["review_rounds"] <= 5:
        raise ValueError("invalid trial resource limits")
    config = local_trial_config(repo, head)
    if any(config[key] != policy.get(f"mandatory_{key}")
           for key in ("local_checks", "worker_checks", "source_checks")):
        raise ValueError("trial checks do not match trusted local authority")
    config["auto_merge"] = False
    for key in ("session_seconds", "max_attempts"):
        config[key] = min(config[key], policy[key])
    config["review_rounds"] = policy["review_rounds"]
    return config


def pin_local_trial_policy(store, repo: Path, local_trial: dict, *, trust_configured_checks: bool = False) -> dict:
    """Atomically pin one local trial and any available protected checker baseline."""
    from .autonomy_runtime import git

    repo = repo.resolve()
    if isinstance(local_trial, dict) and isinstance(local_trial.get("repair_paths"), list):
        local_trial = {**local_trial, "repair_paths": tuple(local_trial["repair_paths"])}
    trial = normalize_local_trial(local_trial)
    head = git(repo, "rev-parse", "HEAD")
    if str(repo) != git(repo, "rev-parse", "--show-toplevel") or head != trial["base"] or git(repo, "status", "--porcelain"):
        raise ValueError("trial requires the exact clean repository base")
    if store.path.resolve().is_relative_to(repo):
        raise ValueError("trial state must be outside the repository")
    config = local_trial_config(repo, head)
    local, worker = minimum_gates(repo)
    if trust_configured_checks:
        local, worker = copy.deepcopy(config["local_checks"]), copy.deepcopy(config["worker_checks"])
    elif config["local_checks"] != local or config["worker_checks"] != worker:
        raise ValueError("configured checks require explicit trusted policy")
    minimum = minimum_source_checks(repo)
    if any(item not in config["source_checks"] for item in minimum):
        raise ValueError("repository configuration removes a required source check")
    policy = {
        "schema_version": 4, "repo": str(repo), "mandatory_local_checks": local,
        "mandatory_worker_checks": worker,
        "mandatory_source_checks": copy.deepcopy(config["source_checks"]),
        "model": "gpt-6.1-terra", "reasoning_effort": "high", "auto_merge": False,
        "session_seconds": min(3600, config["session_seconds"]),
        "concurrency": config["concurrency"], "max_attempts": min(3, config["max_attempts"]),
        "review_rounds": 5,
        "trust": "trusted local trial caller", "worker_profile": worker_profile(config),
        "local_trial": trial,
    }
    path = store.path.parent / "policy.json"
    encoded = json.dumps(policy, indent=2, allow_nan=False) + "\n"
    if len(encoded.encode()) > 65536:
        raise ValueError("local policy exceeds 64 KiB")
    if not path.exists():
        fd, temporary = tempfile.mkstemp(dir=path.parent, prefix=".policy-")
        try:
            with os.fdopen(fd, "w") as stream:
                stream.write(encoded)
            try:
                os.link(temporary, path)
            except FileExistsError:
                pass
        finally:
            os.unlink(temporary)
    existing = load_policy_path(store.path)
    if existing != policy:
        raise ValueError("existing local trial policy differs from request")
    return existing
