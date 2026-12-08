"""Direct source evidence and the shared CLI helpers that cli.py still imports; M9 moves them into cli.py."""

import json
import os
import subprocess
from collections.abc import Iterator
from contextlib import contextmanager
from pathlib import Path
from typing import Annotated, NoReturn

import typer

from . import reaper, runqueue
from .autonomy_runtime import Cancellable
from .source_verify import verify_source

Repo = Annotated[Path, typer.Option(exists=True, file_okay=False)]
_ERRORS = (OSError, ValueError, RuntimeError, subprocess.SubprocessError)


def _emit(value: dict) -> None:
    typer.echo(json.dumps(value, sort_keys=True, allow_nan=False))


def _failure(exc: Exception) -> NoReturn:
    _emit({"schema_version": 1, "status": "incomplete", "detail": str(exc)})
    raise typer.Exit(2)


@contextmanager
def queue_turn(kind: str, ref: str, state: Path, label: str) -> Iterator[None]:
    """Hold a CLI ticket in the per-user runner queue for the whole block, so the command waits behind queued work.
    A reaper ends this process's grandchildren if it is killed, and a clean exit tells it to kill nothing."""
    guard = reaper.start(os.getpid())
    Cancellable.tracker = guard.track
    try:
        seq = runqueue.enqueue(kind, ref, state, label, None)
        with runqueue.turn(seq, cancelled=lambda: False):
            yield
    finally:
        Cancellable.tracker = None
        guard.finish()


AgentBackend = Annotated[str | None, typer.Option("--agent-backend", help="Agent backend: responses (default, API key) or codex (ChatGPT sign-in). Defaults to MENTAT_AGENT_BACKEND.")]


def agent_backend(value: str | None) -> str:
    chosen = value or os.environ.get("MENTAT_AGENT_BACKEND") or "responses"
    if chosen not in ("responses", "codex"):
        raise ValueError(f"unknown agent backend: {chosen}; use responses or codex")
    return chosen


def register(app: typer.Typer) -> None:
    @app.command("source-verify")
    def source_verification(repo: Repo, rev: str, path: str, function: str,
                            spec: Annotated[Path, typer.Option(exists=True, dir_okay=False)]) -> None:
        """Prove a supported committed Python function under an explicit sidecar contract."""
        try:
            if spec.stat().st_size > 16384:
                raise ValueError("source contract is too large")
            contract = json.loads(spec.read_text())
            if not isinstance(contract, dict) or set(contract) != {"inputs", "requires", "ensures"}:
                raise ValueError("source contract needs inputs, requires, and ensures")
            result = verify_source(repo, rev, path, function, **contract)
        except _ERRORS as exc:
            _failure(exc)
        _emit(result)
        raise typer.Exit({"proved": 0, "counterexample": 1, "incomplete": 2}[result["status"]])
