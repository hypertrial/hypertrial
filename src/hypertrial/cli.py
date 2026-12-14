"""Hypertrial command line: the Docker runner VM, its image build, the Claude API key and the Duke bridge."""

import getpass
import os
import signal
import subprocess
import sys
import time
from contextlib import contextmanager
from importlib.metadata import version
from pathlib import Path
from typing import Annotated, NoReturn
from uuid import uuid4

import typer

from . import colima, process
from .audit import export, mutate
from .audit.records import Detection
from .bridge import Bridge, clear_secret, identity, secret_status, serve, set_secret
from .canonical import json_bytes

app = typer.Typer(pretty_exceptions_enable=False)
system_app = typer.Typer(no_args_is_help=True)
runner_app = typer.Typer(no_args_is_help=True)
image_app = typer.Typer(no_args_is_help=True)
settings_app = typer.Typer(no_args_is_help=True)
api_key_app = typer.Typer(no_args_is_help=True)
audit_app = typer.Typer(no_args_is_help=True)
report_app = typer.Typer(no_args_is_help=True)
app.add_typer(system_app, name="system", help="Check the runner VM and Hypertrial's identity.")
app.add_typer(runner_app, name="runner", help="Manage the dedicated Docker runner VM.")
app.add_typer(image_app, name="image", help="Build a repository's runner image.")
app.add_typer(audit_app, name="audit", help="Check an audit's evidence against seeded mutations.")
app.add_typer(report_app, name="report", help="Check a published report's export.")
app.add_typer(settings_app, name="settings", help="Set the Claude API key.")
settings_app.add_typer(
    api_key_app, name="api-key", help="Keep the Claude API key in the macOS Keychain."
)

_USER_ERRORS = (OSError, ValueError, RuntimeError, subprocess.SubprocessError)


@app.callback(invoke_without_command=True)
def configure(
    ctx: typer.Context,
    version_option: Annotated[bool, typer.Option("--version", help="Show version.")] = False,
    version_json: Annotated[
        bool, typer.Option("--json", help="With --version, print the Hypertrial identity as JSON.")
    ] = False,
    state: Annotated[Path | None, typer.Option("--state", envvar="HYPERTRIAL_STATE")] = None,
) -> None:
    """Hypertrial: the local Docker runner and the Duke bridge."""
    if version_json and not version_option:
        raise typer.BadParameter("--json applies to --version")
    if version_option:
        if version_json:
            typer.echo(json_bytes(identity()).decode().rstrip())
        else:
            typer.echo(f"hypertrial {version('hypertrial')}")
        raise typer.Exit()
    xdg_state = Path(os.environ.get("XDG_STATE_HOME", ""))
    ctx.obj = {
        "state": state
        or (xdg_state if xdg_state.is_absolute() else Path.home() / ".local/state") / "hypertrial",
    }
    if ctx.invoked_subcommand is None:
        typer.echo(ctx.get_help())
        raise typer.Exit()


_STOP_SIGNALS = (signal.SIGTERM, signal.SIGHUP)


def _exit_on_signal(signum, frame) -> None:
    # Raise so the finally blocks run and close() kills the runner children; repeats are ignored.
    for stop in _STOP_SIGNALS:
        signal.signal(stop, signal.SIG_IGN)
    if process.request_stop(signum):  # spawn() exits once the child it is starting is stopped
        return
    raise SystemExit(128 + signum)


@contextmanager
def _exit_on_stop_signals():
    previous = {}
    for signum in _STOP_SIGNALS:
        if signal.getsignal(signum) != signal.SIG_IGN:  # an inherited ignore (nohup) is kept
            previous[signum] = signal.signal(signum, _exit_on_signal)
    try:
        yield
    finally:
        for signum, handler in previous.items():
            signal.signal(signum, handler)


@app.command("bridge")
def bridge_command(ctx: typer.Context, stdio: bool = typer.Option(False, "--stdio")) -> None:
    """Serve the local versioned JSONL protocol on standard input and output."""
    if not stdio:
        raise typer.BadParameter("--stdio is required")
    with _exit_on_stop_signals():
        serve(ctx.obj["state"])


def _print(result: dict) -> None:
    typer.echo(json_bytes(result).decode().rstrip())


def _error(exc: Exception) -> NoReturn:
    result = {"schema_version": 2, "status": "incomplete", "detail": str(exc)}
    if isinstance(exc, colima.RunnerError):  # its next names the operator's next action
        result["next_action"] = exc.next
    _print(result)
    raise typer.Exit(2)


def _operation(ctx: typer.Context, kind: str, params: dict) -> dict:
    """Run one runner change as a bridge operation receipt, as Duke does, and wait for its result."""
    bridge = Bridge(ctx.obj["state"])
    operation_id = uuid4().hex
    try:
        bridge.operation_start({"operationId": operation_id, **params}, kind)
        snapshot = bridge.operation_get({"operationId": operation_id})
        while snapshot["status"] == "running":
            time.sleep(1)
            snapshot = bridge.operation_get({"operationId": operation_id})
    except KeyboardInterrupt:
        typer.echo(
            f"Stopped waiting; operation {operation_id} was stopped with the bridge.", err=True
        )
        raise typer.Exit(130) from None
    finally:
        bridge.close()  # kills a runner child still running, so Ctrl-C does not leave it behind
    if snapshot["status"] != "completed":
        raise colima.RunnerError(
            snapshot.get("error", f"Operation {snapshot['status']}"), snapshot.get("next", "none")
        )
    return snapshot["result"]


@system_app.command("status")
def system_status() -> None:
    """Show the runner VM and Hypertrial's pinned identity."""
    _print({"core": identity(), "runner": colima.status()})


@runner_app.command("status")
def runner_status() -> None:
    """Report the runner VM's state, resources, host mounts and tool versions."""
    _print(colima.status())


@runner_app.command("start")
def runner_start(
    ctx: typer.Context,
    recreate: Annotated[
        bool, typer.Option("--recreate", help="Delete the runner VM and all its images first.")
    ] = False,
) -> None:
    """Start the runner VM. A drifted VM is refused unless --recreate is given."""
    try:
        with _exit_on_stop_signals():
            _print(_operation(ctx, "runner.start", {"recreate": recreate}))
    except _USER_ERRORS as exc:
        _error(exc)


@runner_app.command("stop")
def runner_stop(ctx: typer.Context) -> None:
    """Remove Hypertrial's containers and stop the runner VM."""
    try:
        with _exit_on_stop_signals(), Bridge(ctx.obj["state"]).runner_change():
            _print(colima.stop())
    except _USER_ERRORS as exc:
        _error(exc)


@image_app.command("build")
def image_build(
    ctx: typer.Context,
    repo: Annotated[Path, typer.Option(help="Local Git repository.")] = Path("."),
    revision: Annotated[str | None, typer.Option(help="Full commit ID; default HEAD.")] = None,
) -> None:
    """Build the committed Dockerfile, verify it runs as user 65534, and print the image ID."""
    try:
        params = {
            "repo": str(repo.resolve()),
            **({} if revision is None else {"revision": revision}),
        }
        with _exit_on_stop_signals():
            _print({"status": "pass", **_operation(ctx, "runner.image.build", params)})
    except _USER_ERRORS as exc:
        _error(exc)


_DETECTION_WORDS = {
    Detection.DETECTED: "yes",
    Detection.UNDETECTED: "no",
    Detection.INVALID: "invalid",
}


@audit_app.command("mutate")
def audit_mutate(
    ctx: typer.Context,
    audit: Annotated[str, typer.Argument(help="Audit ID.")],
    limit: Annotated[
        int, typer.Option(help="Most mutations to run.", min=1)
    ] = mutate.DEFAULT_LIMIT,
) -> None:
    """Seed mutations of the audit's pinned source, after a healthy control, and show which passing checks detect them."""
    try:
        result = mutate.run(ctx.obj["state"], audit, limit=limit)
    except _USER_ERRORS as exc:
        typer.echo(str(exc), err=True)
        raise typer.Exit(1) from None
    header = ("Mutation", "Location", "Detected", "By check")
    rows = [
        (
            f"{item.candidate.original} -> {item.candidate.mutated}",
            f"{item.candidate.path}:{item.candidate.line}:{item.candidate.column}",
            _DETECTION_WORDS[item.record.detection],
            ", ".join(item.failed_by),
        )
        for item in result.mutations
    ]
    widths = [max(len(str(row[index])) for row in [header, *rows]) for index in range(len(header))]
    for row in [header, *rows]:
        typer.echo(
            "  ".join(
                str(cell).ljust(width) for cell, width in zip(row, widths, strict=True)
            ).rstrip()
        )
    detected = sum(item.record.detection is Detection.DETECTED for item in result.mutations)
    invalid = sum(item.record.detection is Detection.INVALID for item in result.mutations)
    typer.echo(f"detected {detected} of {len(rows)} ({invalid} invalid)")
    if result.total > len(rows):
        typer.echo(f"skipped {result.total - len(rows)} candidates beyond --limit {limit}")


@report_app.command("verify")
def report_verify(
    path: Annotated[Path, typer.Argument(help="A report.json export.")],
) -> None:
    """Check an exported report.json without the store: each record's digest and dependencies, the report record, and the stale records. Exits 1 on a changed, missing or invalid record."""
    try:
        lines, problems = export.verify(path)
    except _USER_ERRORS as exc:
        typer.echo(str(exc), err=True)
        raise typer.Exit(2) from None
    for line in lines:
        typer.echo(line)
    if problems:
        raise typer.Exit(1)


@api_key_app.command(
    "set",
    help="Store the Claude API key in the Keychain. Reads one line from stdin; a terminal is prompted without echo.",
)
def api_key_set() -> None:
    try:
        value = getpass.getpass("Claude API key: ") if sys.stdin.isatty() else sys.stdin.readline()
        _print(set_secret(value.strip()))
    except _USER_ERRORS as exc:
        _error(exc)


@api_key_app.command(
    "clear", help="Remove the Claude API key from the Keychain. Clearing an unset key is harmless."
)
def api_key_clear() -> None:
    try:
        _print(clear_secret())
    except _USER_ERRORS as exc:
        _error(exc)


@api_key_app.command(
    "status",
    help="Show whether the Claude API key is set and its last four characters. It is never shown.",
)
def api_key_show() -> None:
    try:
        _print(secret_status())
    except _USER_ERRORS as exc:
        _error(exc)
