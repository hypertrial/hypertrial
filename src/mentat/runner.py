"""Run trusted behavior checks against a fresh candidate snapshot in the Docker runner."""

from __future__ import annotations

import io
import json
import os
import platform
import re
import secrets
import stat
import subprocess
import tarfile
import tempfile
from functools import partial
from pathlib import PurePosixPath

from . import colima, process
from .evidence import decode_json
from .project import CHECKS_PREFIX, validate_staged

_MAX_OUTPUT = 1024 * 1024
_MAX_ARTIFACT = 1024 * 1024
MAX_RUN_OUTPUT = 16 * 1024 * 1024
_DOCKER_PATH = "/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin"
# Limits for Build-flow containers; the worker's limits come from workspace.json.
_BUILD_LIMITS = {"cpus": 1, "memory_mib": 1024, "pids": 128}


def _absolute_search_path(path: str, default: str) -> str:
    # A relative entry would resolve tools from the staged candidate directory.
    return (
        os.pathsep.join(part for part in path.split(os.pathsep) if os.path.isabs(part)) or default
    )


def _arguments(argv: list[str], checks: str) -> list[str]:
    return [
        checks + "/" + arg.removeprefix(CHECKS_PREFIX) if arg.startswith(CHECKS_PREFIX) else arg
        for arg in argv
    ]


def _process(argv, *, cwd=None, env=None, timeout=30, input_file=None, output_limit=_MAX_OUTPUT):
    return process.run(
        argv,
        cwd=cwd,
        env=env,
        timeout=timeout,
        stdin=input_file,
        output_limit=output_limit,
    )


def docker(context, *args, timeout=30, input_file=None, output_limit=_MAX_OUTPUT):
    try:
        return _process(
            ["docker", "--context", context, *args],
            timeout=timeout,
            input_file=input_file,
            output_limit=output_limit,
        )
    except (OSError, subprocess.SubprocessError, TimeoutError, RuntimeError) as exc:
        raise ValueError(f"Docker command failed: {exc}") from exc


def local_context() -> str:
    """The runner VM's Docker context, once its VM is running and unshared."""
    if platform.system() != "Darwin" or platform.machine() != "arm64":
        raise ValueError("Docker runner requires macOS on Apple silicon")
    state = colima.status()
    if state["state"] != "running" or state["mounts"] != "unshared":
        raise colima.RunnerError(state["detail"], state["next"])
    return colima.CONTEXT


def engine_info(context: str) -> dict:
    """The engine must be linux/arm64 and enforce memory, CPU and process limits."""
    code, output, _ = docker(
        context,
        "info",
        "--format",
        "{{.OSType}}/{{.Architecture}} {{.ServerVersion}} {{.MemoryLimit}} {{.CPUCfsQuota}} {{.PidsLimit}}",
        timeout=20,
    )
    engine = output.split()
    if code or len(engine) != 5 or engine[0] not in (b"linux/aarch64", b"linux/arm64"):
        raise ValueError("Docker engine must run Linux on arm64")
    if engine[2:] != [b"true", b"true", b"true"]:
        raise ValueError("Docker engine must enforce memory, CPU, and process limits")
    return {"platform": engine[0].decode("ascii"), "engine_version": engine[1].decode("ascii")}


def inspect_image(context: str, reference: str) -> dict:
    """Validate a local image by ID or digest: linux/arm64 and no declared volumes."""
    code, output, _ = docker(
        context,
        "image",
        "inspect",
        "--format",
        "{{.Id}} {{.Os}}/{{.Architecture}} {{json .Config}}",
        reference,
        timeout=20,
    )
    if code:
        raise ValueError(f"Docker image is unavailable: {reference}")
    try:
        image_id, image_platform, config = output.decode("ascii").rstrip("\n").split(" ", 2)
        config = json.loads(config) or {}
    except (UnicodeDecodeError, ValueError, TypeError) as exc:
        raise ValueError("Could not inspect Docker image") from exc
    if not re.fullmatch(r"sha256:[0-9a-f]{64}", image_id):
        raise ValueError("invalid image ID")
    if image_platform != "linux/arm64":
        raise ValueError("Docker image must be linux/arm64")
    # Docker 29 omits an empty Volumes key, so a missing key means no volumes.
    if config.get("Volumes"):
        raise ValueError("Docker image must not declare volumes")
    image_path = next(
        (value.removeprefix("PATH=") for value in config.get("Env") or [] if value.startswith("PATH=")),
        _DOCKER_PATH,
    )
    return {"image_id": image_id, "platform": image_platform,
            "path": _absolute_search_path(image_path, _DOCKER_PATH)}


def runner_info(project) -> dict:
    context = local_context()
    reference = project.contract.docker_image
    if not isinstance(reference, str) or not re.fullmatch(r"[^\s@]+@sha256:[0-9a-f]{64}", reference):
        raise ValueError("verification requires a contract docker_image pinned by sha256 digest")
    image = inspect_image(context, reference)
    return {
        "runner": "docker",
        "context": context,
        "image": reference,
        "image_id": image["image_id"],
        "path": image["path"],
        **engine_info(context),
    }


def isolation_flags(limits: dict, labels: dict[str, str]) -> list[str]:
    """Flags shared by Build-flow containers and worker containers: no network, no privilege, bounded resources."""
    memory = f"{limits['memory_mib']}m"
    flags = [
        "--network", "none",
        "--pull", "never",
        "--no-healthcheck",
        "--log-driver", "none",
        "--cap-drop", "ALL",
        "--security-opt", "no-new-privileges",
        "--user", "65534:65534",
        "--cpus", str(limits["cpus"]),
        "--memory", memory,
        "--memory-swap", memory,
        "--pids-limit", str(limits["pids"]),
    ]
    for key, value in labels.items():
        flags += ["--label", f"{key}={value}"]
    return flags


def _relative(name):
    path = PurePosixPath(name)
    if (
        not name
        or path.is_absolute()
        or any(p in ("", ".", "..") for p in name.split("/"))
        or "\\" in name
    ):
        raise ValueError("invalid staged path")
    return path


def _stage_archive(archive, candidate_files, trusted_files):
    candidate_entries, links = validate_staged(candidate_files)
    trusted_entries, _ = validate_staged(trusted_files, trusted=True)
    with tarfile.open(fileobj=archive, mode="w") as tar:
        directories = set()

        def directory(name, mode):
            if name not in directories:
                item = tarfile.TarInfo(name)
                item.type = tarfile.DIRTYPE
                item.mode = mode
                item.uid = item.gid = 0
                tar.addfile(item)
                directories.add(name)

        directory("mentat", 0o755)
        directory("mentat/candidate", 0o777)
        directory("mentat/checks", 0o755)
        directory("mentat/artifacts", 0o777)
        for prefix, entries, trusted in (
            ("candidate", candidate_entries, False),
            ("checks", trusted_entries, True),
        ):
            for name, entry in entries.items():
                relative = _relative(name)
                mode, data = entry
                base = "mentat/" + prefix
                for part in relative.parts[:-1]:
                    base += "/" + part
                    directory(base, 0o755 if trusted else 0o777)
                item = tarfile.TarInfo(base + "/" + relative.name)
                item.mode = 0o555 if trusted else mode | 0o222
                item.uid = item.gid = 0
                if mode == 0o120000:
                    item.type = tarfile.SYMTYPE
                    item.linkname = links[name]
                    item.mode = 0o777
                    tar.addfile(item)
                else:
                    item.size = len(data)
                    tar.addfile(item, io.BytesIO(data))
    archive.seek(0)


def _artifact(path):
    directory = os.open(path.parent, os.O_RDONLY | os.O_DIRECTORY | getattr(os, "O_NOFOLLOW", 0))
    try:
        fd = os.open(
            path.name,
            os.O_RDONLY | getattr(os, "O_NOFOLLOW", 0) | getattr(os, "O_NONBLOCK", 0),
            dir_fd=directory,
        )
    finally:
        os.close(directory)
    try:
        if not stat.S_ISREG(os.fstat(fd).st_mode):
            raise ValueError("artifact is not a regular file")
        with os.fdopen(fd, "rb", closefd=False) as stream:
            data = stream.read(_MAX_ARTIFACT + 1)
        if len(data) > _MAX_ARTIFACT:
            raise ValueError("artifact exceeds limit")
        return data
    finally:
        os.close(fd)


def _docker_artifact(context, name, artifact):
    code, archive, _ = docker(
        context,
        "cp",
        f"{name}:/mentat/artifacts/{artifact}",
        "-",
        output_limit=_MAX_ARTIFACT + 128 * 1024,
    )
    if code:
        return None
    with tarfile.open(fileobj=io.BytesIO(archive), mode="r:*") as tar:
        members = tar.getmembers()
        if (
            len(members) != 1
            or members[0].name != artifact
            or not members[0].isfile()
            or members[0].size > _MAX_ARTIFACT
        ):
            raise ValueError("invalid artifact archive")
        return tar.extractfile(members[0]).read(_MAX_ARTIFACT + 1)  # pyright: ignore[reportOptionalMemberAccess]  # isfile() is checked above, so extractfile returns a file


def container_state(context: str, name: str, code: int) -> str | None:
    """Why a finished container did not exit normally with `code`, or None when it did."""
    inspect_code, output, _ = docker(context, "inspect", "--format", "{{json .State}}", name)
    state = json.loads(output) if not inspect_code else {}
    if state.get("OOMKilled"):
        return "candidate exceeded its memory limit"
    if state.get("Error"):
        return "candidate container error: " + str(state["Error"])[:200]
    if state.get("Status") != "exited" or state.get("ExitCode") != code:
        return "candidate container did not exit normally"
    return None


_PHASE_ERRORS = (
    OSError,
    ValueError,
    RuntimeError,
    TimeoutError,
    subprocess.SubprocessError,
    json.JSONDecodeError,
    tarfile.TarError,
)


def _record_status(check, result, code, oom):
    result["exit_code"] = code
    if oom or code < 0 or code in (125, 126, 127, 137):
        result["detail"] = "Check terminated abnormally"
    elif code == 0:
        result.update(status="pass", detail="Check passed")
    elif code in check.violation_exit_codes:
        result.update(status="violation", detail="Check reported a violation")
    else:
        result["detail"] = "Check exited unexpectedly"
    if check.case_report or check.negative_control:
        result["command_status"] = result["status"]


def _collect_artifact(read_artifact, number, artifact, prefix, result, files, remaining):
    # remaining is a one-element list so every helper debits the same run budget in place.
    try:
        if remaining[0] == 0:
            raise ValueError("run output limit reached")
        data = read_artifact(artifact)
        if data is None or len(data) > remaining[0]:
            raise ValueError("artifact missing or exceeds run output limit")
        key = f"{prefix}.artifact-{number:03d}.{artifact}"
        files[key] = data
        result.setdefault("artifacts", {})[artifact] = key
        remaining[0] -= len(data)
        return data
    except (OSError, ValueError, RuntimeError, tarfile.TarError):
        result.setdefault("artifact_omissions", []).append(artifact)
        return None


def _record_case_report(check, result, report_data):
    try:
        report = decode_json(report_data) if report_data is not None else None
        if isinstance(report, dict) and isinstance(report.get("cases"), dict):
            result["case_results"] = {
                case: value
                for case, value in report["cases"].items()
                if case in check.case_report.required_cases
                and isinstance(value, str)
                and value in ("pass", "fail", "skip", "error")
            }
        if (
            not isinstance(report, dict)
            or set(report) != {"schema_version", "cases"}
            or type(report["schema_version"]) is not int
            or report["schema_version"] != 1
            or not isinstance(report["cases"], dict)
            or set(report["cases"]) != set(check.case_report.required_cases)
            or any(
                value not in ("pass", "fail", "skip", "error") for value in report["cases"].values()
            )
        ):
            raise ValueError("invalid case report")
        result["case_results"] = report["cases"]
        outcomes = set(report["cases"].values())
        if (
            outcomes & {"skip", "error"}
            or (result["status"] == "pass" and "fail" in outcomes)
            or (result["status"] == "violation" and "fail" not in outcomes)
        ):
            result.update(
                status="incomplete",
                detail="Case report is inconclusive or contradicts exit code",
            )
    except (ValueError, TypeError, UnicodeError):
        result.update(status="incomplete", detail="Missing or invalid case report")


def _record_outputs(check, result, prefix, stdout, stderr, read_artifact, files, remaining):
    report_data = None
    if check.case_report:
        number = check.artifacts.index(check.case_report.artifact) + 1
        report_data = _collect_artifact(
            read_artifact, number, check.case_report.artifact, prefix, result, files, remaining
        )
    if check.case_report:
        _record_case_report(check, result, report_data)
    for suffix, data in (("stdout", stdout), ("stderr", stderr)):
        if data:
            if len(data) > remaining[0]:
                result.setdefault("log_omissions", []).append(suffix)
                continue
            key = f"{prefix}.{suffix}.log"
            files[key] = data
            result[suffix] = key
            remaining[0] -= len(data)
    for number, artifact in enumerate(check.artifacts, start=1):
        if not check.case_report or artifact != check.case_report.artifact:
            _collect_artifact(read_artifact, number, artifact, prefix, result, files, remaining)


def _container_command(name, run_id, info, argv):
    return [
        "create",
        "--name",
        name,
        *isolation_flags(_BUILD_LIMITS, {"org.hypertrial.mentat.run": run_id}),
        "--workdir",
        "/mentat/candidate",
        "--env",
        "HOME=/tmp",
        "--env",
        f"PATH={info['path']}",
        "--env",
        "MENTAT_CANDIDATE_DIR=/mentat/candidate",
        "--env",
        "MENTAT_CHECKS_DIR=/mentat/checks",
        "--env",
        "MENTAT_ARTIFACTS_DIR=/mentat/artifacts",
        "--entrypoint",
        argv[0],
        info["image_id"],
        *argv[1:],
    ]


def _docker_phase(project, snapshot, context, run_id, info, files, remaining, check, result, prefix, args):
    name = "mentat-" + secrets.token_hex(16)
    created = False
    try:
        argv = _arguments([*check.effective_argv(), *args], "/mentat/checks")
        command = _container_command(name, run_id, info, argv)
        # Track the name even if the CLI is interrupted after Docker creates it.
        created = True
        create_code, _, diagnostic = docker(context, *command)
        if create_code:
            raise RuntimeError(
                "container creation failed: " + diagnostic.decode(errors="replace")[:2048]
            )
        with tempfile.TemporaryFile() as archive:
            _stage_archive(archive, snapshot.files, project.files)
            copy_code, _, diagnostic = docker(
                context, "cp", "-", f"{name}:/", input_file=archive
            )
            if copy_code:
                raise RuntimeError(
                    "container staging failed: " + diagnostic.decode(errors="replace")[:2048]
                )
        code, stdout, stderr = docker(
            context, "start", "-a", name, timeout=check.timeout_seconds
        )
        _record_status(check, result, code, container_state(context, name, code) is not None)
        _record_outputs(
            check,
            result,
            prefix,
            stdout,
            stderr,
            lambda artifact: _docker_artifact(context, name, artifact),
            files,
            remaining,
        )
    except _PHASE_ERRORS as exc:
        result.update(status="incomplete", detail=str(exc) or "Check could not complete")
    finally:
        if created:
            try:
                cleanup, _, diagnostic = docker(context, "rm", "-f", "-v", name, timeout=20)
                cleanup_failed = bool(cleanup and b"No such container" not in diagnostic)
            except (RuntimeError, ValueError):
                cleanup_failed = True
            if cleanup_failed:
                result.update(
                    status="incomplete",
                    detail=f"{result['detail']}. Container cleanup failed ({name})",
                )


def run_behavior(
    project, snapshot, info, run_id, *, output_budget=None, checkpoint=None
) -> tuple[list[dict], dict[str, bytes]]:
    if output_budget is not None and (
        type(output_budget) is not int or not 0 <= output_budget <= MAX_RUN_OUTPUT
    ):
        raise ValueError("Invalid remaining run output budget")
    results, files = [], {}
    remaining = [MAX_RUN_OUTPUT if output_budget is None else output_budget]
    phase = partial(_docker_phase, project, snapshot, info["context"], run_id, info, files, remaining)
    for index, check in enumerate(project.contract.behavior, start=1):
        if checkpoint is not None:
            checkpoint()
        prefix = f"check-{index:03d}"
        result = {
            "id": check.id,
            "claim": check.claim,
            "status": "incomplete",
            "detail": "Check did not complete",
            "exit_code": None,
        }
        if check.case_report or check.negative_control:
            result["command_status"] = "incomplete"
        results.append(result)
        if check.case_report:
            result["required_cases"] = check.case_report.required_cases
        phase(check, result, prefix, [])
        if check.negative_control and result["status"] == "pass":
            if checkpoint is not None:
                checkpoint()
            control = {
                "status": "incomplete",
                "detail": "Check did not complete",
                "exit_code": None,
            }
            control["command_status"] = "incomplete"
            if check.case_report:
                control["required_cases"] = check.case_report.required_cases
            result["negative_control"] = control
            phase(check, control, prefix + ".negative-control", check.negative_control.args)
            expected = (
                control["status"] == "violation"
                and control["exit_code"] == check.negative_control.violation_exit_code
            )
            if check.case_report and expected:
                expected = all(
                    value == ("fail" if case == check.negative_control.failing_case else "pass")
                    for case, value in control["case_results"].items()
                )
            control["qualified"] = expected
            if not expected:
                result.update(
                    status="incomplete",
                    detail="Negative control did not demonstrate the expected violation",
                )
    return results, files
