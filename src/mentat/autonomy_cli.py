"""Additive CLI for session-scoped autonomous work and direct source evidence."""

import json
import os
import stat
import subprocess
from collections.abc import Iterator
from contextlib import contextmanager
from pathlib import Path
from typing import Annotated, NoReturn

import typer

from . import reaper, runqueue
from .autonomy import Coordinator, initialize, load_config, state_path
from .autonomy_integration import create_adapter
from .autonomy_policy import pin_policy
from .autonomy_projection import project
from .autonomy_responses import ResponsesAgent
from .autonomy_runtime import Cancellable, CodexAgent, GitHub, git
from .autonomy_state import Store
from .source_verify import verify_source
from .worker_docker import DockerWorker, runner_ready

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


def _agent(backend: str) -> ResponsesAgent | CodexAgent:
    return CodexAgent() if backend == "codex" else ResponsesAgent()


def _store(ctx: typer.Context, repo: Path) -> Store:
    return Store(state_path(repo.resolve(), ctx.obj["state"]))


def private_directory(path: Path) -> Path:
    """Create a directory only the operator can access, and refuse one that is shared."""
    path.mkdir(mode=0o700, exist_ok=True)
    info = path.lstat()
    if not stat.S_ISDIR(info.st_mode) or info.st_uid != os.getuid() or info.st_mode & 0o077:
        raise ValueError("trial state must be owned by the operator and inaccessible to other users")
    return path


def private_store(state: Path, repo: Path) -> Store:
    path = state_path(repo, state)
    root = Path(state).expanduser().resolve()
    for directory in (root, path.parent.parent, path.parent):
        private_directory(directory)
    if path.exists() or path.is_symlink():
        info = path.lstat()
        if not stat.S_ISREG(info.st_mode) or info.st_uid != os.getuid() or info.st_nlink != 1:
            raise ValueError("unsafe trial database")
    return Store(path)


def register(app: typer.Typer) -> None:
    integration_app = typer.Typer(no_args_is_help=True, help="Serve the local integration contract.")
    app.add_typer(integration_app, name="integration")

    @app.command("init")
    def init_workspace(ctx: typer.Context, repo: Repo, merge_policy: Annotated[str, typer.Option(help="Trusted merge enforcement: github-protected or explicit controller-private.")] = "github-protected", trust_configured_checks: Annotated[bool, typer.Option(help="Trust the reviewed configured checks as mandatory gates.")] = False) -> None:
        """Initialize a versioned autonomy policy without altering application runtime."""
        try:
            config = initialize(repo)
            options = {"trust_configured_checks": True} if trust_configured_checks else {}
            policy = pin_policy(repo, ctx.obj["state"], config, merge_policy=merge_policy, **options)
            _emit({"schema_version": 1, "status": "initialized", "configuration": config,
                   "local_policy": policy,
                   "next": "Review and commit .mentat/workspace.json, then run mentat run --repo PATH."})
        except _ERRORS as exc:
            _failure(exc)

    def execute(ctx: typer.Context, repo: Path, resume: str | None, integration_file: Path | None,
                allow_origin: list[str], spec_surface: str | None = None, *, backend: str | None = None) -> None:
        adapter = None
        try:
            repo = repo.resolve()
            with queue_turn("autonomy", "mentat autonomy resume" if resume else "mentat autonomy run",
                            Path(ctx.obj["state"]).expanduser().resolve(), str(repo)):
                # Preflight once per operation: refuse before any session state is written.
                runner_ready(load_config(repo, git(repo, "rev-parse", "HEAD")))
                store = _store(ctx, repo)
                agent = _agent(agent_backend(backend))
                coordinator = Coordinator(repo, store, agent, DockerWorker(), GitHub())
                if integration_file is not None:
                    adapter = create_adapter(repo=repo.resolve(), store=store, session_id=lambda: coordinator.session_id,
                                             project=lambda raw, timeout: project(raw, store_path=store.path, timeout=timeout),
                                             connection_file=integration_file, allowed_origins=allow_origin,
                                             stop=lambda: coordinator.control("stop", {}),
                                             is_active=lambda: coordinator.session_id is not None and not coordinator.stop.is_set())
                    adapter.start()
                elif allow_origin:
                    raise ValueError("--allow-origin requires --integration-file")
                result = coordinator.run(resume=resume, **({"spec_surface": spec_surface} if spec_surface is not None else {}))
                session = result["session"]
                _emit({"schema_version": 1, "status": session["status"],
                       "session_id": session["id"], "jobs": len(result["jobs"]),
                       "requirements": len(result["requirements"]), "claims": len(result["claims"]),
                       "formal_completion": "inspect individual evidence and gaps"})
        except _ERRORS as exc:
            _failure(exc)
        finally:
            if adapter is not None:
                adapter.close()

    @app.command("run")
    def run_workspace(ctx: typer.Context, repo: Repo, integration_file: Path | None = None,
                      allow_origin: Annotated[list[str] | None, typer.Option()] = None,
                      spec_surface: Annotated[str | None, typer.Option(help="Review one committed FAS surface without agent file edits.")] = None,
                      backend: AgentBackend = None) -> None:
        """Run autonomous SCL, IVL and IIL within one bounded coding session."""
        execute(ctx, repo, None, integration_file, allow_origin or [], spec_surface, backend=backend)

    @app.command("resume")
    def resume_workspace(ctx: typer.Context, repo: Repo, session: str | None = None,
                         integration_file: Path | None = None,
                         allow_origin: Annotated[list[str] | None, typer.Option()] = None,
                         backend: AgentBackend = None) -> None:
        """Resume durable work without discarding prior attempts or findings."""
        try:
            session_id = session or _store(ctx, repo).snapshot()["session"]["id"]
        except _ERRORS as exc:
            _failure(exc)
        execute(ctx, repo, session_id, integration_file, allow_origin or [], backend=backend)

    @app.command("status")
    def workspace_status(ctx: typer.Context, repo: Repo, session: str | None = None,
                         output_json: Annotated[bool, typer.Option("--json")] = False) -> None:
        """Inspect the exact revision and work retained by a session."""
        try:
            store = _store(ctx, repo)
            selected = session or store.integration_latest_session()
            value = project(store.integration_snapshot(selected), store_path=store.path)
            if output_json:
                _emit(value)
            else:
                typer.echo(f"Session {value['session']['id']}: {value['session']['status']}")
                typer.echo(f"Revision: {value['session']['head']}")
                typer.echo(f"{len(value['requirements'])} requirements; {len(value['claims'])} claims; {len(value['jobs'])} jobs")
                typer.echo("Formal assurance is reported per claim with explicit gaps.")
        except _ERRORS as exc:
            _failure(exc)

    @integration_app.command("serve")
    def integration_serve(ctx: typer.Context, repo: Repo, session: Annotated[str, typer.Option()],
                          connection_file: Annotated[Path, typer.Option()],
                          allow_origin: Annotated[list[str] | None, typer.Option()] = None) -> None:
        """Serve a saved session for inspection and optional feedback."""
        adapter = None
        try:
            store = _store(ctx, repo)
            selected = store.integration_snapshot(session)["session"]["id"]
            adapter = create_adapter(repo=repo.resolve(), store=store, session_id=lambda: selected,
                                     project=lambda raw, timeout: project(raw, store_path=store.path, timeout=timeout),
                                     connection_file=connection_file, allowed_origins=allow_origin or ())
            adapter.start()
            adapter.wait()
        except KeyboardInterrupt:
            pass
        except _ERRORS as exc:
            _failure(exc)
        finally:
            if adapter is not None:
                adapter.close()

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
