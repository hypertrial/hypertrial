"""Workspace configuration defaults and validation for the autonomy controller."""

import copy
import re
from pathlib import Path
from typing import Any

from .autonomy_policy import workspace_config
from .project import safe_relative_path

MODEL = "gpt-6.1-terra"


def default_config(repo: Path) -> dict:
    return workspace_config(repo, MODEL)


def validate_source_checks(checks: object) -> None:
    if not isinstance(checks, list) or len(checks) > 128:
        raise ValueError("invalid source checks")
    total = 0
    for check in checks:
        if not isinstance(check, dict) or not {"path", "function", "inputs", "requires", "ensures"} <= set(check) or set(check) - {"path", "function", "inputs", "requires", "ensures", "claim_id", "requirement_id", "counterexample_cases", "timeout_ms"}:
            raise ValueError("invalid source check")
        if not isinstance(check["path"], str):
            raise ValueError("invalid source path")
        safe_relative_path(check["path"])
        if not isinstance(check["function"], str) or not check["function"].isidentifier():
            raise ValueError("invalid source function")
        if not isinstance(check["inputs"], dict) or any(not isinstance(k, str) or not k.isidentifier() or v not in ("int", "bool") for k, v in check["inputs"].items()):
            raise ValueError("invalid source inputs")
        if any(not isinstance(check[k], str) or not check[k] or len(check[k]) > 4096 for k in ("requires", "ensures")):
            raise ValueError("invalid source predicates")
        if any(k in check and (not isinstance(check[k], str) or not check[k]) for k in ("claim_id", "requirement_id")):
            raise ValueError("invalid source identity")
        if "timeout_ms" in check and (type(check["timeout_ms"]) is not int or not 1 <= check["timeout_ms"] <= 30000):
            raise ValueError("invalid source timeout")
        identity = (check["path"], check["function"])
        cases = check.get("counterexample_cases", [])
        if not isinstance(cases, list) or len(cases) > 8:
            raise ValueError("invalid counterexample cases")
        total += len(cases)
        case_seen = set()
        for case in cases:
            if not isinstance(case, dict) or set(case) != {"path", "function"}:
                raise ValueError("invalid counterexample case")
            if not isinstance(case["path"], str):
                raise ValueError("invalid counterexample path")
            safe_relative_path(case["path"])
            if not isinstance(case["function"], str) or not case["function"].isidentifier():
                raise ValueError("invalid counterexample function")
            key = (case["path"], case["function"])
            if key in case_seen or key == identity:
                raise ValueError("duplicate counterexample case")
            case_seen.add(key)
    if total > 128:
        raise ValueError("too many counterexample cases")


RUNNER_BOUNDS = {"cpus": (1, 4), "memory_mib": (512, 7168), "pids": (64, 4096)}


def validate_runner(value: Any) -> dict:
    if not isinstance(value, dict) or set(value) != {"image", *RUNNER_BOUNDS, "work_mib", "tmp_mib"}:
        raise ValueError("invalid runner configuration")
    image = value["image"]
    if image is not None and not (isinstance(image, str) and re.fullmatch(r"sha256:[0-9a-f]{64}", image)):
        raise ValueError("invalid runner image")
    for key, (low, high) in RUNNER_BOUNDS.items():
        if type(value[key]) is not int or not low <= value[key] <= high:
            raise ValueError(f"invalid runner {key}")
    for key in ("work_mib", "tmp_mib"):
        if type(value[key]) is not int or value[key] < 1:
            raise ValueError(f"invalid runner {key}")
    # tmpfs pages are charged to the container's memory limit.
    if value["work_mib"] + value["tmp_mib"] > value["memory_mib"] - 512:
        raise ValueError("runner tmpfs sizes exceed the memory limit minus 512 MiB")
    return copy.deepcopy(value)


def validate_config(value: Any) -> dict:
    if isinstance(value, dict) and value.get("schema_version") == 1:
        raise ValueError("workspace.json schema 1 uses the removed Lima worker; add runner and run mentat image build --pin")
    expected = set(default_config(Path("/nonexistent")))
    if not isinstance(value, dict) or set(value) != expected or value.get("schema_version") != 2:
        raise ValueError("unsupported workspace configuration")
    if value["model"] != MODEL or value["reasoning_effort"] != "high":
        raise ValueError("loop agents must use GPT-6.1 Terra at high effort")
    for key, maximum in (("session_seconds", 7200), ("concurrency", 3), ("max_attempts", 3)):
        if type(value[key]) is not int or not 1 <= value[key] <= maximum:
            raise ValueError(f"invalid {key}")
    if type(value["auto_merge"]) is not bool:
        raise ValueError("auto_merge must be boolean")
    for key in ("remote", "base_branch"):
        if (
            not isinstance(value[key], str)
            or not re.fullmatch(r"[A-Za-z0-9_./-]{1,100}", value[key])
            or value[key].startswith("-")
        ):
            raise ValueError(f"invalid {key}")
    for key in ("local_checks", "worker_checks"):
        if not isinstance(value[key], list) or len(value[key]) > 32:
            raise ValueError(f"invalid {key}")
        for argv in value[key]:
            if (
                not isinstance(argv, list)
                or not argv
                or any(not isinstance(x, str) or len(x) > 4096 or "\0" in x for x in argv)
            ):
                raise ValueError("checks must be argument arrays")
    validate_source_checks(value["source_checks"])
    validate_runner(value["runner"])
    if not isinstance(value["scope"], str) or not value["scope"].strip():
        raise ValueError("a reviewed scope is required")
    return copy.deepcopy(value)
