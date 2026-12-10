"""Verify a Git commit against a separately approved project contract."""

import getpass
import json
import math
import os
import subprocess
import sys
import time
from collections.abc import Callable, Iterator
from contextlib import AbstractContextManager, contextmanager, nullcontext
from importlib.metadata import version
from pathlib import Path
from typing import Annotated, Literal, NoReturn
from uuid import uuid4

import typer

from . import (
    campaign,
    colima,
    decisions,
    evidence,
    image,
    local_command,
    reaper,
    runqueue,
    service,
    spec_review,
    verification,
)
from .autonomy_runtime import Cancellable, codex_status
from .canonical import decode_json, json_bytes
from .claims import provenance_lines
from .command import emit, finish, operator_confirm, visible_text
from .decision import approval as _approval
from .decision import saved_run as _saved_run
from .decision import scope as _scope
from .project import Project, load_project, safe_relative_path
from .project_formal import run_formal, tool_info
from .runner import run_behavior, runner_info
from .showcases.polaris.cli import app as polaris_app
from .source_verify import verify_source

app = typer.Typer(pretty_exceptions_enable=False)
spec_app = typer.Typer(no_args_is_help=True)
claims_app = typer.Typer(no_args_is_help=True)
evidence_app = typer.Typer(no_args_is_help=True)
decisions_app = typer.Typer(no_args_is_help=True)
proof_app = typer.Typer(no_args_is_help=True)
showcase_app = typer.Typer(no_args_is_help=True)
app.add_typer(spec_app, name="spec", help="Review and approve a project contract.")
app.add_typer(
    claims_app, name="claims", help="Render and publish review copies of contract claims."
)
app.add_typer(evidence_app, name="evidence", help="Inspect and export run evidence.")
app.add_typer(decisions_app, name="decisions", help="List and verify the decision journal.")
app.add_typer(proof_app, name="proof", help="Prepare and check approved Lean proof tasks.")
app.add_typer(showcase_app, name="showcase", help="Try Mentat on a real project.")
system_app = typer.Typer(no_args_is_help=True)
runner_app = typer.Typer(no_args_is_help=True)
image_app = typer.Typer(no_args_is_help=True)
app.add_typer(system_app, name="system", help="Check Codex, the runner VM and Mentat's identity.")
app.add_typer(runner_app, name="runner", help="Manage the dedicated Docker runner VM.")
app.add_typer(image_app, name="image", help="Create, build and pin a repository's runner image.")
workspace_app = typer.Typer(no_args_is_help=True)
scope_app = typer.Typer(no_args_is_help=True)
audit_app = typer.Typer(no_args_is_help=True)
autonomy_app = typer.Typer(no_args_is_help=True)
cohort_app = typer.Typer(no_args_is_help=True)
rule_app = typer.Typer(no_args_is_help=True)
intent_app = typer.Typer(no_args_is_help=True)
campaign_app = typer.Typer(no_args_is_help=True)
settings_app = typer.Typer(no_args_is_help=True)
api_key_app = typer.Typer(no_args_is_help=True)
notion_token_app = typer.Typer(no_args_is_help=True)
app.add_typer(workspace_app, name="workspace", help="Create and inspect workspaces.")
app.add_typer(scope_app, name="scope", help="Save and approve the audit scope of a workspace.")
app.add_typer(audit_app, name="audit", help="Start, inspect and cancel module-scoped audits.")
app.add_typer(autonomy_app, name="autonomy", help="Start, follow, stop and resume autonomous sessions on a repository.")
app.add_typer(cohort_app, name="cohort", help="Import and start a blind cohort of case folders, and inspect it.")
app.add_typer(rule_app, name="rule", help="Decide one rule of a completed audit.")
app.add_typer(intent_app, name="intent", help="Answer one question of a completed audit.")
app.add_typer(campaign_app, name="campaign", help="Show the Run Again campaign of an approved scope.")
app.add_typer(settings_app, name="settings", help="Set the OpenAI API key and other local settings.")
settings_app.add_typer(api_key_app, name="api-key", help="Keep the OpenAI API key in the macOS Keychain.")
settings_app.add_typer(notion_token_app, name="notion-token", help="Keep the Notion token in the macOS Keychain.")
showcase_app.add_typer(polaris_app, name="polaris", help="Replay a Polaris configuration bug.")

Repo = Annotated[Path, typer.Option(exists=True, file_okay=False, help="Local Git repository.")]
Base = Annotated[str, typer.Option(help="Full commit ID containing the approved contract.")]
Against = Annotated[str | None, typer.Option(help="Full commit ID, or approved for the last approved base, to compare with the base.")]
JsonOutput = Annotated[bool, typer.Option("--json", help="Emit machine-readable JSON.")]
Reason = Annotated[str | None, typer.Option(help="Why. Required for reject and defer.")]
_USER_ERRORS = (OSError, ValueError, subprocess.SubprocessError)
_ERRORS = (OSError, ValueError, RuntimeError, subprocess.SubprocessError)
_CLI_ACTOR = "cli_tty"


def _emit(value: dict) -> None:
    typer.echo(json.dumps(value, sort_keys=True, allow_nan=False))


def _failure(exc: Exception) -> NoReturn:
    _emit({"schema_version": 1, "status": "incomplete", "detail": str(exc)})
    raise typer.Exit(2)


@contextmanager
def queue_turn(kind: str, ref: str, state: Path, label: str,
               reserved: Callable[[], AbstractContextManager] = nullcontext) -> Iterator[None]:
    """Hold a CLI ticket in the per-user runner queue for the whole block, so the command waits behind queued work.
    `reserved` is held only while the ticket is enqueued, as the bridge holds its reservation for an enqueue.
    A reaper ends this process's grandchildren if it is killed, and a clean exit tells it to kill nothing."""
    guard = reaper.start(os.getpid())
    Cancellable.tracker = guard.track
    try:
        with reserved():
            seq = runqueue.enqueue(kind, ref, state, label, None)
        with runqueue.turn(seq, cancelled=lambda: False):
            yield
    finally:
        Cancellable.tracker = None
        guard.finish()


AgentBackend = Annotated[str | None, typer.Option("--agent-backend", help="Agent backend: claude (default, ant sign-in), responses (API key) or codex (ChatGPT sign-in). Defaults to MENTAT_AGENT_BACKEND.")]


def selected_backend(value: str | None) -> str:
    chosen = value or os.environ.get("MENTAT_AGENT_BACKEND") or "claude"
    if chosen not in ("claude", "responses", "codex"):
        raise ValueError(f"unknown agent backend: {chosen}; use claude, responses or codex")
    return chosen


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


def _cost_cap_value(value: float) -> float:
    if not math.isfinite(value) or value <= 0:
        raise typer.BadParameter("must be a finite dollar amount greater than zero")
    return value


def _time_limit_value(value: int) -> int:
    if not 60 <= value <= 3600:
        raise typer.BadParameter("must be between 60 and 3600 seconds")
    return value


CostCap = Annotated[
    float,
    typer.Option("--cost-cap", callback=_cost_cap_value, help="Dollar cap on model spending for a local analysis."),
]
TimeLimit = Annotated[
    int,
    typer.Option("--time", callback=_time_limit_value, help="Time limit in seconds for a local analysis, 60 to 3600."),
]
AuditTime = Annotated[int, typer.Option("--time", callback=_time_limit_value, help="Time limit in seconds, 60 to 3600.")]
NoOpen = Annotated[bool, typer.Option("--no-open", help="Do not open the local analysis report in a browser.")]
KeepSnapshot = Annotated[bool, typer.Option("--keep-snapshot", help="Keep this local snapshot.")]


def _repair_path_values(values: list[str] | None) -> list[str] | None:
    if values and len(values) > 128:
        raise typer.BadParameter("at most 128 --repair-path values")
    for value in values or ():
        try:
            safe_relative_path(value)
        except ValueError as exc:
            raise typer.BadParameter(f"{exc}; use a path relative to the repository root, such as src/app.py") from exc
    if values and len(set(values)) != len(values):
        raise typer.BadParameter("each --repair-path must be given once")
    return values


RepairPath = Annotated[
    list[str] | None,
    typer.Option("--repair-path", callback=_repair_path_values,
                 help="Repository-relative file a local analysis may repair (files only; protected files are refused); repeat for several. Default: none, read-only."),
]


def _analyze_here(ctx: typer.Context, cost_cap: float, time_limit: int, no_open: bool, keep_snapshot: bool,
                  agent_backend: str | None, repair_path: list[str] | None) -> int:
    """Run the local analysis on the selected backend; Codex is a plan with no dollar cap, so --cost-cap is refused."""
    try:
        backend = selected_backend(agent_backend)
    except ValueError as exc:
        raise typer.BadParameter(str(exc)) from exc
    if backend == "codex" and _given(ctx, "cost_cap"):
        raise typer.BadParameter("--cost-cap does not apply to --agent-backend codex; a ChatGPT plan has no dollar cap")
    if backend == "claude" and cost_cap < 1:
        raise typer.BadParameter("--cost-cap must be at least 1 for --agent-backend claude; one call reserves up to $0.82")
    with queue_turn("audit", "mentat check", evidence.resolve_state(ctx.obj["state"]), os.getcwd()):
        return local_command.run(ctx.obj["state"], cost_cap=None if backend == "codex" else cost_cap, seconds=time_limit,
                                 open_report=not no_open, backend=backend, keep_snapshot=keep_snapshot,
                                 repair_paths=tuple(repair_path or ()))


@app.callback(invoke_without_command=True)
def configure(
    ctx: typer.Context,
    version_option: Annotated[bool, typer.Option("--version", help="Show version.")] = False,
    version_json: Annotated[
        bool, typer.Option("--json", help="With --version, print the Mentat identity as JSON.")
    ] = False,
    state: Annotated[Path | None, typer.Option("--state", envvar="MENTAT_STATE")] = None,
    cost_cap: CostCap = 2.0,
    time_limit: TimeLimit = 1800,
    no_open: NoOpen = False,
    keep_snapshot: KeepSnapshot = False,
    agent_backend: AgentBackend = None,
    repair_path: RepairPath = None,
) -> None:
    """Analyze this Git repository when no subcommand is given."""
    if version_json and not version_option:
        raise typer.BadParameter("--json applies to --version")
    if version_option:
        if version_json:
            typer.echo(json_bytes(service.identity()).decode().rstrip())
        else:
            typer.echo(f"mentat {version('hypertrial-mentat')}")
        raise typer.Exit()
    xdg_state = Path(os.environ.get("XDG_STATE_HOME", ""))
    ctx.obj = {
        "state": state
        or (xdg_state if xdg_state.is_absolute() else Path.home() / ".local/state") / "mentat",
    }
    if ctx.invoked_subcommand is None:
        raise typer.Exit(_analyze_here(ctx, cost_cap, time_limit, no_open, keep_snapshot, agent_backend, repair_path))
    if (_given(ctx, "cost_cap") or _given(ctx, "time_limit") or _given(ctx, "no_open") or _given(ctx, "keep_snapshot")
            or _given(ctx, "agent_backend") or _given(ctx, "repair_path")):
        raise typer.BadParameter("pass --cost-cap/--time/--no-open after `check`, or with no subcommand; also pass --keep-snapshot, --agent-backend and --repair-path after `check`")


def _given(ctx: typer.Context, name: str) -> bool:
    source = ctx.get_parameter_source(name)
    return source is not None and source.name != "DEFAULT"


@app.command("check")
def check_repository(ctx: typer.Context, cost_cap: CostCap = 2.0, time_limit: TimeLimit = 1800,
                     no_open: NoOpen = False, keep_snapshot: KeepSnapshot = False,
                     agent_backend: AgentBackend = None, repair_path: RepairPath = None) -> None:
    """Analyze this Git repository, as bare mentat does."""
    raise typer.Exit(_analyze_here(ctx, cost_cap, time_limit, no_open, keep_snapshot, agent_backend, repair_path))


def _state(ctx: typer.Context, project: Project, *, create: bool = True) -> Path:
    return evidence.state_directory(ctx.obj["state"], create=create, candidate_root=project.root)


def _confirm(message: str, project: Project) -> None:
    """The terminal prompt is the TTY gate for every decision."""
    operator_confirm(f"{message}?")


def _prepare(state: Path, project: Project, kind: str, **params) -> tuple[str, dict]:
    """Prepare one confirmed operator decision; the request ID stays with the caller for the commit."""
    request = uuid4().hex
    return request, service.prepare(state, project, kind, request_id=request, **params)


def _error(exc: Exception, output_json: bool) -> None:
    result = {"schema_version": 2, "status": "incomplete", "detail": str(exc)}
    if isinstance(exc, colima.RunnerError):  # its next names the operator's next action
        result["next_action"] = exc.next
    finish(result, output_json)


@claims_app.command("render")
def render_claims(
    repo: Repo,
    base: Annotated[str | None, typer.Option(help="Full commit ID whose contract to render. Prints the Claims Spec and writes nothing.")] = None,
    output_json: JsonOutput = False,
) -> None:
    """Regenerate working-tree .mentat/claims.md from the contract, or with --base print the Claims Spec at that commit."""
    try:
        if base is not None:
            _print(service.claims_render(repo, base))
            return
        service.claims_write(repo)
    except _USER_ERRORS as exc:
        _error(exc, output_json)
        return
    finish({"status": "pass", "detail": ".mentat/claims.md is up to date"}, output_json)


def _review_claims(
    repo: Path, base: str | None, notion: str | None, output_json: bool, *, publish: bool
) -> None:
    try:
        result = service.claims_sync(repo, base, notion, publish=publish)
    except _USER_ERRORS as exc:
        _error(exc, output_json)
        return
    passed = result["local"] == "pass" and result["notion"] != "violation"
    finish({"status": "pass" if passed else "violation", "detail": result["detail"]}, output_json)


@claims_app.command("check")
def check_claims(
    repo: Repo,
    base: Annotated[str | None, typer.Option(help="Full commit ID to check.")] = None,
    notion: Annotated[str | None, typer.Option(help="Notion page URL or ID.")] = None,
    output_json: JsonOutput = False,
) -> None:
    """Check the local Claims Spec and optionally its Notion copy."""
    _review_claims(repo, base, notion, output_json, publish=False)


@claims_app.command("publish")
def publish_claims(
    repo: Repo,
    base: Base,
    notion: Annotated[str, typer.Option(help="Notion page URL or ID.")],
    output_json: JsonOutput = False,
) -> None:
    """Publish a committed Claims Spec to the selected Notion page."""
    _review_claims(repo, base, notion, output_json, publish=True)


@app.command("bridge")
def bridge_command(ctx: typer.Context, stdio: bool = typer.Option(False, "--stdio")) -> None:
    """Serve the local versioned JSONL protocol on standard input and output."""
    if not stdio:
        raise typer.BadParameter("--stdio is required")
    from .bridge import serve

    serve(ctx.obj["state"])


@app.command()
def doctor(
    ctx: typer.Context,
    repo: Repo,
    base: Base,
    output_json: JsonOutput = False,
) -> None:
    """Check the selected runtime and model tools."""
    try:
        project = load_project(repo, base)
        runtime = runner_info(project)
        problems = []
        try:
            tools = tool_info(project)
        except _USER_ERRORS as exc:
            tools = {}
            problems.append(str(exc))
        result = {
            "schema_version": 2,
            "status": "incomplete" if problems else "pass",
            **_scope(project),
            "runtime": runtime,
            "tools": tools,
        }
        if problems:
            result["diagnostics"] = problems
            result["detail"] = "\n".join(problems)
        if not output_json:
            typer.echo(evidence.json_bytes({"runtime": runtime, "tools": tools}).decode().rstrip())
        finish(result, output_json)
    except _USER_ERRORS as exc:
        _error(exc, output_json)


@spec_app.command("check")
def check_spec(
    ctx: typer.Context,
    repo: Repo,
    base: Base,
    output_json: JsonOutput = False,
    against: Against = None,
) -> None:
    """Show the committed contract and the digest to approve."""
    try:
        project = load_project(repo, base)
        result = {**service.spec_check(_state(ctx, project, create=False), project, against), "status": "pass"}
        if not output_json:
            spec_review.show(result)
        finish(result, output_json)
    except _USER_ERRORS as exc:
        _error(exc, output_json)


@spec_app.command("import-openspec")
def import_openspec(
    repo: Repo,
    base: Annotated[str, typer.Option(help="Full commit ID containing OpenSpec capability specs.")],
    output_json: JsonOutput = False,
) -> None:
    """Draft claims from committed OpenSpec specs for operator review."""
    try:
        result = service.spec_import_openspec(repo, base)
    except _USER_ERRORS as exc:
        _error(exc, output_json)
        return
    if not output_json:
        typer.echo(f"OpenSpec draft from {result['revision']}")
        for entry in result["claims"]:
            claim = entry["claim"]
            typer.echo(f"\n{claim['id']} · {visible_text(claim['title'])} · needs a behavior check")
            typer.echo(visible_text(claim["statement"], multiline=True))
            for line in provenance_lines(claim["provenance"]):
                typer.echo(visible_text(line))
        for item in result["diagnostics"]:
            typer.echo(visible_text(f"{item['path']}:{item['line']} · {item['detail']}"))
    finish(result, output_json)


@spec_app.command("approve")
def approve_spec(
    ctx: typer.Context,
    digest: str,
    repo: Repo,
    base: Base,
    against: Against = None,
) -> None:
    """Approve the exact contract reviewed in the terminal."""
    try:
        project = load_project(repo, base)
        if digest != project.fingerprint:
            raise ValueError("Approval must name the digest displayed by spec check")
        state = _state(ctx, project)
        summary = service.spec_check(state, project, against)
        spec_review.show(summary)
        _confirm(f"Approve contract {digest} for candidate execution in the Docker runner", project)
        request, prepared = _prepare(state, project, decisions.APPROVAL)
        service.commit(state, prepared["token"], request, actor=_CLI_ACTOR)
        finish({"status": "pass", "contract_digest": digest}, False)
    except _USER_ERRORS as exc:
        _error(exc, False)


@proof_app.command("build-image")
def build_proof_image(ctx: typer.Context, output_json: JsonOutput = False) -> None:
    """Build the Mentat Lean image. Network is used only by this build."""
    from .bridge import Bridge

    def build() -> dict:
        with Bridge(ctx.obj["state"]).runner_change():
            return service.lean_image_build()

    _show(output_json, build)


@proof_app.command("prepare")
def prepare_proof(
    ctx: typer.Context,
    repo: Repo,
    base: Base,
    rev: Annotated[str, typer.Option(help="Full candidate commit ID.")],
    output: Annotated[Path, typer.Option("--out", help="New editable task directory.")],
    target: Annotated[
        list[str] | None,
        typer.Option(help="Selected formal check ID; repeat for multiple targets."),
    ] = None,
    output_json: JsonOutput = False,
) -> None:
    """Freeze approved targets and create separate editable source tasks."""
    from .bridge import Bridge

    try:
        state = evidence.resolve_state(ctx.obj["state"])
        with queue_turn("proof", "mentat proof prepare", state, str(repo.resolve()), Bridge(state).proof_reservation):
            result = service.proof_prepare(ctx.obj["state"], repo, base, rev, str(output.resolve()), targets=target)
        finish(result, output_json)
    except _USER_ERRORS as exc:
        _error(exc, output_json)


@proof_app.command("check")
def check_proof(
    ctx: typer.Context,
    campaign_id: str,
    submission: Annotated[Path, typer.Option(exists=True, file_okay=False)],
    output_json: JsonOutput = False,
) -> None:
    """Snapshot source submissions and record an independently checked attempt."""
    from .bridge import Bridge

    try:
        state = evidence.resolve_state(ctx.obj["state"])
        with queue_turn("proof", "mentat proof check", state, str(submission.resolve()), Bridge(state).proof_reservation):
            result = service.proof_check(ctx.obj["state"], campaign_id, str(submission.resolve()))
        finish(result, output_json)
    except _USER_ERRORS as exc:
        _error(exc, output_json)


@proof_app.command("get")
def get_proof(ctx: typer.Context, campaign_id: str, output_json: JsonOutput = False) -> None:
    """Show a proof campaign: its targets, latest attempts, usage and checker."""
    _show(output_json, lambda: service.proof_get(ctx.obj["state"], campaign_id))


@proof_app.command("list")
def list_proofs(
    ctx: typer.Context,
    repo: Repo,
    base: Annotated[str | None, typer.Option(help="Full commit ID containing the approved contract.")] = None,
    rev: Annotated[str | None, typer.Option(help="Full candidate commit ID.")] = None,
    output_json: JsonOutput = False,
) -> None:
    """List the proof campaigns of a repository, optionally narrowed to a base or candidate."""
    _show(output_json, lambda: service.proof_list(ctx.obj["state"], repo, base, rev))


@app.command()
def verify(
    ctx: typer.Context,
    repo: Repo,
    base: Base,
    rev: Annotated[str, typer.Option(help="Full candidate commit ID.")],
    proof_campaign: Annotated[
        list[str] | None,
        typer.Option(help="Recheck a matching proof campaign; repeat for disjoint targets."),
    ] = None,
    output_json: JsonOutput = False,
) -> None:
    """Run the approved formal and behavior checks for a commit."""
    try:
        with queue_turn("verification", "mentat verify", evidence.resolve_state(ctx.obj["state"]), str(repo.resolve())):
            record = verification.verify(
                repo,
                base,
                rev,
                proof_campaign,
                state_root=ctx.obj["state"],
                read_approval=_approval,
                scope=_scope,
                tool_info=tool_info,
                run_formal=run_formal,
                runner_info=runner_info,
                run_behavior=run_behavior,
            )
        finish(record, output_json)
    except _USER_ERRORS as exc:
        _error(exc, output_json)


@evidence_app.command("export")
def export_evidence(
    ctx: typer.Context,
    run_id: Annotated[str | None, typer.Argument(help="Run to check, or to export with --out.")] = None,
    campaign_id: Annotated[str | None, typer.Option("--campaign", help="Export this campaign's bundle to --out.")] = None,
    cohort_id: Annotated[str | None, typer.Option("--cohort", help="Export this cohort's bundle to --out.")] = None,
    output: Annotated[Path | None, typer.Option("--out", help="New directory for the bundle; required with --campaign or --cohort.")] = None,
    output_json: JsonOutput = False,
) -> None:
    """Check a run's local integrity, or export a run's, campaign's or cohort's bundle to --out."""
    if output is not None:
        if [run_id, campaign_id, cohort_id].count(None) != 2:
            raise typer.BadParameter("Give exactly one of RUN_ID, --campaign or --cohort")
        _show(output_json, lambda: {"status": "pass", **service.evidence_export(
            evidence.state_directory(ctx.obj["state"], create=False), run_id=run_id, campaign_id=campaign_id,
            cohort_id=cohort_id, out=output.resolve())})
        return
    if campaign_id is not None or cohort_id is not None:
        raise typer.BadParameter("--out is required with --campaign or --cohort")
    if run_id is None:
        raise typer.BadParameter("Give exactly one of RUN_ID, --campaign or --cohort")
    try:
        result = service.evidence_check(evidence.state_directory(ctx.obj["state"], create=False), run_id)
        emit(result, output_json)
        if not output_json and "source_qualification_status" in result:
            typer.echo(f"Source qualification  {result['source_qualification_status']}")
    except _USER_ERRORS as exc:
        _error(exc, output_json)
    except (KeyError, TypeError, AttributeError):
        _error(ValueError("Invalid saved verification record"), output_json)


@evidence_app.command("verify")
def verify_evidence(
    bundle: Annotated[Path, typer.Argument(exists=True, file_okay=False, help="An evidence bundle directory.")],
    output_json: JsonOutput = False,
) -> None:
    """Check a bundle alone, without the state it came from; exit 0 when it passes and 1 when not."""
    try:
        result = service.evidence_verify(bundle.resolve())
    except _USER_ERRORS as exc:
        finish({"status": "violation", "detail": str(exc)}, output_json)
        return
    if not output_json:
        for check in result["checks"]:
            typer.echo(f"{check['name']}  {check['status']}  {check['detail']}")
    finish(result, output_json)


@evidence_app.command("compare")
def compare_evidence(
    ctx: typer.Context,
    before_run: str,
    after_run: str,
    output_json: JsonOutput = False,
    across_contracts: Annotated[
        bool, typer.Option(help="Review saved runs across approved contract revisions.")
    ] = False,
) -> None:
    """Compare intact verification runs by claim."""

    try:
        state = evidence.state_directory(ctx.obj["state"], create=False)
        _saved_run(state, before_run)
        _saved_run(state, after_run)
        result = service.evidence_compare(
            state, before_run, after_run, across_contracts=across_contracts
        )
        if not output_json:
            for side in ("before", "after"):
                run = result[side]
                typer.echo(
                    f"{side.title()}  {run['revision']}  {run['status']}  (run {run['run_id']})"
                )
                if "source_qualification_status" in run:
                    typer.echo(f"  Source qualification  {run['source_qualification_status']}")
                if across_contracts:
                    typer.echo(f"  Base {run['base']}  Approval {run['contract_digest']}")
                typer.echo(f"  Manifest  {run['manifest']}")
                if run["behavior_skipped"]:
                    typer.echo("  Behavior skipped because formal checks did not pass.")
            if result["environment_changed"]:
                typer.echo("Recorded tools or runner metadata differ between the runs.")
            if across_contracts:
                typer.echo("Contract history review")
                for key, value in result["input_changes"].items():
                    typer.echo(f"  {key.replace('_', ' ')}  {value}")
                for claim in result["claims"]:
                    typer.echo(f"Claim {claim['id']}  Definition {claim['definition']}")
                    for side in ("before", "after"):
                        item = claim[side]
                        if item is None:
                            typer.echo(f"  {side}  absent")
                            continue
                        typer.echo(f"  {side}  {visible_text(item['statement'])}")
                        for check in item["checks"]:
                            typer.echo(f"    {check['kind']} {check['id']}  {check['status']}")
                finish(result, False)
                return
            for claim in result["claims"]:
                typer.echo(f"Claim {claim['id']}  {visible_text(claim['statement'])}")
                for check in claim["checks"]:
                    typer.echo(
                        f"  {check['kind']} {check['id']}  "
                        f"{check['before']['status']} -> {check['after']['status']}"
                    )
                    for side in ("before", "after"):
                        bundle = Path(result[side]["bundle"])
                        for group in ("artifacts", "logs"):
                            for name, filename in check[side].get(group, {}).items():
                                typer.echo(f"    {side} {name}  {bundle / filename}")
    except _USER_ERRORS as exc:
        _error(exc, output_json)
        return
    except (KeyError, TypeError, AttributeError):
        _error(ValueError("Invalid saved verification record"), output_json)
        return
    finish(result, output_json)


@evidence_app.command("inspect")
def inspect_evidence(
    ctx: typer.Context,
    run_id: Annotated[str, typer.Argument(help="Saved project verification run to show.")],
    output_json: JsonOutput = False,
) -> None:
    """Show a saved run's claims and checks, without local paths, commands or logs."""
    try:
        result = service.evidence_inspect(evidence.state_directory(ctx.obj["state"], create=False), run_id)
    except _USER_ERRORS as exc:
        _error(exc, output_json)
        return
    except (KeyError, TypeError, AttributeError):
        _error(ValueError("Invalid saved verification record"), output_json)
        return
    if not output_json:
        for claim in result["claims"]:
            typer.echo(f"Claim {claim['id']}  {visible_text(claim['statement'])}")
            for check in claim["checks"]:
                typer.echo(f"  {check['method']} {check['id']}  {check['status']}")
    finish({"status": "pass", **result}, output_json)


@app.command()
def accept(ctx: typer.Context, run_id: str, repo: Repo, base: Base) -> None:
    """Accept a complete passing run under the current approval."""
    try:
        project = load_project(repo, base)
        state = _state(ctx, project)
        _, record = _saved_run(state, run_id)
        _confirm(f"Accept candidate {record['revision']} from run {run_id}", project)
        request, prepared = _prepare(state, project, decisions.ACCEPTANCE, run_id=run_id)
        service.commit(state, prepared["token"], request, actor=_CLI_ACTOR)
        finish({"status": "pass", "run_id": run_id}, False)
    except _USER_ERRORS as exc:
        _error(exc, False)


@app.command()
def review(
    ctx: typer.Context,
    action: Literal["reject", "defer", "resume"],
    run_id: str,
    repo: Repo,
    base: Base,
    reason: Reason = None,
) -> None:
    """Reject, defer or resume the review of a saved run under the current approval."""
    try:
        project = load_project(repo, base)
        state = _state(ctx, project)
        _, record = _saved_run(state, run_id)
        _confirm(f"{action.title()} candidate {record['revision']} from run {run_id}", project)
        request, prepared = _prepare(state, project, decisions.REVIEW, run_id=run_id, action=action,
                                     reason=reason)
        service.commit(state, prepared["token"], request, actor=_CLI_ACTOR)
        finish({"status": "pass", "run_id": run_id}, False)
    except _USER_ERRORS as exc:
        _error(exc, False)


@decisions_app.command("list")
def list_decisions(
    ctx: typer.Context,
    kind: Annotated[str | None, typer.Option(help="Only entries of this kind.")] = None,
    output_json: JsonOutput = False,
) -> None:
    """List journal entries, newest first, at most 500."""
    try:
        state = evidence.state_directory(ctx.obj["state"])
        listed = service.list_entries(state, kind=kind)
    except _USER_ERRORS as exc:
        _error(exc, output_json)
        return
    if output_json:
        finish({"status": "pass", **listed}, True)
        return
    for entry in listed["entries"]:
        typer.echo(f"{entry['seq']}  {entry['at']}  {entry['kind']}  {entry['choice']}  "
                   f"{entry['actor']}  {entry['requestId']}")
    if listed["truncated"]:
        typer.echo("Output truncated: more entries match. Narrow the list with --kind.", err=True)


@decisions_app.command("verify")
def verify_decisions(ctx: typer.Context, output_json: JsonOutput = False) -> None:
    """Validate the whole decision journal; exit 0 when valid and 1 when it is not."""
    try:
        state = evidence.state_directory(ctx.obj["state"])
        count = len(decisions.read(state))
    except _USER_ERRORS as exc:
        finish({"status": "violation", "detail": str(exc)}, output_json)
        return
    finish({"status": "pass", "entries": count}, output_json)


def _print(result: dict) -> None:
    typer.echo(json_bytes(result).decode().rstrip())


@system_app.command("status")
def system_status() -> None:
    """Show the Codex preflight, the runner VM and Mentat's pinned identity."""
    _print({"mentat": service.identity(), "codex": codex_status(), "runner": colima.status()})


@runner_app.command("status")
def runner_status() -> None:
    """Report the runner VM's state, resources, host mounts and tool versions."""
    _print(colima.status())


@runner_app.command("start")
def runner_start(
    ctx: typer.Context,
    recreate: Annotated[bool, typer.Option("--recreate", help="Delete the runner VM and all its images first.")] = False,
) -> None:
    """Start the runner VM. A drifted VM is refused unless --recreate is given."""
    try:
        _print(_operation(_mentat_state(ctx), "runner.start", {"recreate": recreate}))
    except _USER_ERRORS as exc:
        _error(exc, True)


@runner_app.command("stop")
def runner_stop(ctx: typer.Context) -> None:
    """Remove Mentat's containers and stop the runner VM."""
    from .bridge import Bridge

    try:
        with Bridge(ctx.obj["state"]).runner_change():
            _print(colima.stop())
    except _USER_ERRORS as exc:
        _error(exc, True)


@image_app.command("init")
def image_init(
    template: Annotated[str, typer.Option(help="Template: rust, python or node.")],
    repo: Annotated[Path, typer.Option(help="Local Git repository.")] = Path("."),
) -> None:
    """Write .mentat/Dockerfile from a template; commit it, then run mentat image build."""
    try:
        _print({"status": "pass", "path": str(image.init(repo.resolve(), template))})
    except _USER_ERRORS as exc:
        _error(exc, True)


@image_app.command("build")
def image_build(
    ctx: typer.Context,
    repo: Annotated[Path, typer.Option(help="Local Git repository.")] = Path("."),
    revision: Annotated[str | None, typer.Option(help="Full commit ID; default HEAD.")] = None,
    pin: Annotated[bool, typer.Option("--pin", help="Write runner.image into .mentat/workspace.json.")] = False,
) -> None:
    """Build the committed Dockerfile, verify it runs as user 65534, and print the image ID."""
    try:
        root = repo.resolve()
        params = {"repo": str(root), **({} if revision is None else {"revision": revision})}
        result = _operation(_mentat_state(ctx), "runner.image.build", params)
        if pin:
            result["pinned"] = str(image.pin(root, result["imageId"]))
        _print({"status": "pass", **result})
    except _USER_ERRORS as exc:
        _error(exc, True)


def _mentat_state(ctx: typer.Context) -> Path:
    return evidence.state_directory(ctx.obj["state"])


def _operation(state: Path, kind: str, params: dict) -> dict:
    """Run one runner change as a bridge operation receipt, as Duke does, and wait for its result."""
    from .bridge import Bridge

    bridge = Bridge(state)
    operation_id = uuid4().hex
    bridge.operation_start({"operationId": operation_id, **params}, kind)
    try:
        snapshot = bridge.operation_get({"operationId": operation_id})
        while snapshot["status"] in ("running", "cancel_requested"):
            time.sleep(1)
            snapshot = bridge.operation_get({"operationId": operation_id})
    except KeyboardInterrupt:  # the receipt reconciles to interrupted once nothing holds its owner lock
        typer.echo(f"Stopped waiting; operation {operation_id} is abandoned and will read as interrupted.", err=True)
        raise typer.Exit(130) from None
    if snapshot["status"] != "completed":
        raise colima.RunnerError(snapshot.get("error", f"Operation {snapshot['status']}"), snapshot.get("next", "none"))
    return snapshot["result"]


def _report(result: dict, output_json: bool) -> None:
    """The result as JSON with --json; otherwise one line per field, with nested values as JSON."""
    if output_json:
        _print(result)
        return
    for key, value in result.items():
        typer.echo(f"{key}  {value if isinstance(value, str) else json_bytes(value).decode().rstrip()}")


def _show(output_json: bool, action: Callable[[], dict]) -> None:
    try:
        result = action()
    except _USER_ERRORS as exc:
        _error(exc, output_json)
        return
    _report(result, output_json)


@workspace_app.command("create")
def workspace_create(
    ctx: typer.Context,
    repo: Annotated[Path, typer.Argument(exists=True, file_okay=False, help="Local Git repository with commits.")],
    template: Annotated[Literal["rust", "python", "node"], typer.Option(help="Runner image template.")] = "rust",
    output_json: JsonOutput = False,
) -> None:
    """Copy a repository into a workspace and pin its runner image. Waits for the image build."""
    try:
        result = _operation(_mentat_state(ctx), "workspace.create", {"repo": str(repo.resolve()), "template": template})
    except _USER_ERRORS as exc:
        _error(exc, output_json)
        return
    _report(result, output_json)


@workspace_app.command("show")
def workspace_show(ctx: typer.Context, wid: str, output_json: JsonOutput = False) -> None:
    """Show a workspace's record, its copy's HEAD and whether the copy is clean."""
    _show(output_json, lambda: service.workspace_get(_mentat_state(ctx), wid))


@workspace_app.command("list")
def workspace_list(
    ctx: typer.Context,
    repo: Annotated[Path | None, typer.Option(help="Only copies made from this repository.")] = None,
) -> None:
    """List workspaces, newest first."""
    try:
        records = service.workspace_list(_mentat_state(ctx), repo)
    except _USER_ERRORS as exc:
        _error(exc, False)
        return
    for record in records:
        typer.echo(f"{record['workspaceId']}  {record['createdAt']}  {record['sourceRepo']}")


@scope_app.command("draft")
def scope_draft(ctx: typer.Context, wid: str, output_json: JsonOutput = False) -> None:
    """Ask Claude for a scope draft and store it beside the saved scope. Exits 1 when the draft is invalid."""
    from .bridge import Bridge

    try:
        with Bridge(ctx.obj["state"]).runner_change():
            result = service.scope_draft(_mentat_state(ctx), wid, uuid4().hex)
    except _USER_ERRORS as exc:
        _error(exc, output_json)
        return
    _report(result, output_json)
    if result["status"] != "valid":
        raise typer.Exit(1)


@scope_app.command("dry-run")
def scope_dry_run(ctx: typer.Context, wid: str, output_json: JsonOutput = False) -> None:
    """Run each plan command once in the runner at the saved scope's HEAD and predict each obligation's verdict."""
    from .bridge import Bridge

    state = _mentat_state(ctx)
    try:
        with Bridge(ctx.obj["state"]).runner_change():
            counts = service.scope_dry_run(state, wid, uuid4().hex)
        dry_run = service.scope_get(state, wid)["dryRun"]
        if dry_run["status"] == "none":  # the scope moved after the run stored its record
            raise ValueError("The scope changed after the dry run; run it again")
        record = dry_run["record"]
    except _USER_ERRORS as exc:
        _error(exc, output_json)
        return
    verdicts = {check["predicted"] for obligation in record["obligations"] for check in obligation["checks"]}
    status = "incomplete" if "incomplete" in verdicts else "violation" if "violation" in verdicts else "pass"
    exit_code = {"pass": 0, "violation": 1, "incomplete": 2}[status]
    if output_json:
        _print({**counts, "status": status, "obligations": record["obligations"]})
    else:
        typer.echo(f"Check  {status}")
        typer.echo(f"Result  passed {counts['passed']}, failed {counts['failed']}, incomplete {counts['incomplete']}")
        typer.echo(f"Exit  {exit_code}")
        for obligation in record["obligations"]:
            for check in obligation["checks"]:
                typer.echo(f"{obligation['id']}  {' '.join(check['command'])}  {check['predicted']}")
    if exit_code:
        raise typer.Exit(exit_code)


@scope_app.command("diff")
def scope_diff(
    ctx: typer.Context,
    wid: str,
    against: Annotated[Literal["draft", "approved"], typer.Option(help="The form to compare with the saved scope.")] = "draft",
    output_json: JsonOutput = False,
) -> None:
    """List the changes from the saved scope to the draft, or from the approved scope to the saved one."""
    _show(output_json, lambda: service.scope_diff(_mentat_state(ctx), wid, against))


@scope_app.command("save")
def scope_save(
    ctx: typer.Context,
    wid: str,
    form: Annotated[Path, typer.Argument(exists=True, dir_okay=False,
                                         help="JSON object with summary, plan, manifest and requirements.")],
    output_json: JsonOutput = False,
) -> None:
    """Validate and save a workspace's audit scope. It is committed to the copy when anything changed."""
    try:
        values = decode_json(form.read_bytes())
        if not isinstance(values, dict) or set(values) != {"summary", "plan", "manifest", "requirements"}:
            raise ValueError("FORM must be a JSON object with summary, plan, manifest and requirements")
        result = service.scope_save(_mentat_state(ctx), wid, values)
    except _USER_ERRORS as exc:
        _error(exc, output_json)
        return
    _report(result, output_json)
    if result["status"] != "saved":
        raise typer.Exit(1)


def _form(result: dict, which: str) -> dict:
    """One form of a scope.get result, in the shape scope save takes."""
    if which == "saved":
        if result["status"] == "empty":
            raise ValueError("No scope is saved for this workspace")
        if result["status"] == "stale" or "requirements" not in result:
            raise ValueError("The saved scope is not current; save the scope again")
        return {key: result[key] for key in ("summary", "plan", "manifest", "requirements")}
    if which == "draft" and "draft" in result:
        return result["draft"]["form"]
    if which == "approved" and "approved" in result:
        return result["approved"]["form"]
    raise ValueError(f"There is no {which} scope")


@scope_app.command("show")
def scope_show(
    ctx: typer.Context,
    wid: str,
    form: Annotated[Literal["saved", "draft", "approved"] | None,
                    typer.Option(help="Print only this form as JSON, ready to edit and pass to save.")] = None,
    output_json: JsonOutput = False,
) -> None:
    """Show a workspace's saved scope and its approval state."""
    if form is None:
        _show(output_json, lambda: service.scope_get(_mentat_state(ctx), wid))
        return
    try:
        shaped = _form(service.scope_get(_mentat_state(ctx), wid), form)
    except _USER_ERRORS as exc:
        _error(exc, output_json)
        return
    typer.echo(json.dumps(shaped, indent=2, ensure_ascii=False))


@scope_app.command("approve")
def scope_approve(ctx: typer.Context, wid: str) -> None:
    """Approve a workspace's saved scope at Gate A, after its reviewed files and dry-run.json are printed. Needs a terminal and a dry run."""
    try:
        _require_terminal()
        state = _mentat_state(ctx)
        request = uuid4().hex
        review = service.prepare(state, None, decisions.SCOPE_APPROVAL, request_id=request,
                                 target={"workspaceId": wid})
        for item in review["artifacts"]:
            typer.echo(f"--- {item['path']}")
            typer.echo(item["content"])
        operator_confirm(f"Approve the audit scope for workspace {wid}?")
        service.commit(state, review["token"], request, actor=_CLI_ACTOR)
    except _USER_ERRORS as exc:
        _error(exc, False)
        return
    finish({"status": "pass", "detail": f"Scope approved for workspace {wid}"}, False)


def _require_terminal() -> None:
    """The operator gate, checked before a decision is prepared. Same check as command.operator_confirm."""
    if not sys.stdin.isatty() or not sys.stdout.isatty():
        raise ValueError("Operator approval or acceptance requires an interactive terminal")


def _wait(state: Path, aid: str, output_json: bool, *, autonomy: bool = False) -> int:
    """Print the events until the audit or autonomy run ends, and return its exit code. Ctrl-C requests an audit's cancel
    and keeps waiting; an autonomy run is detached, so Ctrl-C only stops following it."""
    events, get = (service.autonomy_events, service.autonomy_get) if autonomy else (service.audit_events, service.audit_get)
    cursor = 0
    while True:
        try:
            page = events(state, aid, cursor)
            for event in page["events"]:
                typer.echo(json_bytes(event).decode().rstrip())
            cursor = page["next"]
            if page["done"]:
                break
            time.sleep(1)
        except KeyboardInterrupt:
            if autonomy:
                typer.echo(f"Stopped following; run {aid} keeps going.", err=True)
                raise typer.Exit(130) from None
            service.audit_cancel(state, aid)
    snapshot = get(state, aid)
    _report(snapshot, output_json)
    return 2 if snapshot.get("exitCode") is None else snapshot["exitCode"]


@audit_app.command("start")
def audit_start(
    ctx: typer.Context,
    wid: str,
    backend: Annotated[Literal["claude", "codex", "responses"],
                       typer.Option(help="Claude (ant sign-in), Codex (ChatGPT plan) or responses (OpenAI API key).")] = "claude",
    time_limit: AuditTime = 1800,
    cost_cap: Annotated[float | None,
                        typer.Option("--cost-cap", help="Dollar cap: 1 to 50 for --backend claude, 0.50 to 50 for --backend responses.")] = None,
    wait: Annotated[bool, typer.Option("--wait", help="Print events and exit with the audit's exit code.")] = False,
    output_json: JsonOutput = False,
) -> None:
    """Start a module-scoped audit of a workspace whose scope is approved."""
    from .bridge import Bridge

    if backend == "codex" and cost_cap is not None:
        raise typer.BadParameter("--cost-cap applies to --backend claude or responses; a ChatGPT plan has no dollar cap")
    try:
        state = _mentat_state(ctx)
        aid = uuid4().hex
        snapshot = service.audit_start(state, aid, wid, time_limit, backend=backend, cost_cap=cost_cap,
                                       runner_guard=Bridge(state).audit_guard)
        if not wait:
            _report(snapshot, output_json)
            return
        code = _wait(state, aid, output_json)
    except _USER_ERRORS as exc:
        _error(exc, output_json)
        return
    raise typer.Exit(code)


@audit_app.command("again")
def audit_again(
    ctx: typer.Context,
    aid: str,
    time_limit: Annotated[int | None, typer.Option("--time", help="Time limit in seconds, 60 to 3600. Defaults to AID's.")] = None,
    wait: Annotated[bool, typer.Option("--wait", help="Print events and exit with the audit's exit code.")] = False,
    output_json: JsonOutput = False,
) -> None:
    """Run again from AID, the latest completed run of its scope: the next run of the campaign, at most 3."""
    from .bridge import Bridge

    try:
        state = _mentat_state(ctx)
        new = uuid4().hex
        wid = service.audit_get(state, aid)["workspaceId"]
        snapshot = service.audit_start(state, new, wid, time_limit, again_of=aid, runner_guard=Bridge(state).audit_guard)
        if not wait:
            if output_json:
                _print(snapshot)
            else:
                typer.echo(f"auditId  {snapshot['auditId']}")
                typer.echo(f"Run  {snapshot['run']} of {campaign.CAP}")
            return
        code = _wait(state, new, output_json)
    except _USER_ERRORS as exc:
        _error(exc, output_json)
        return
    raise typer.Exit(code)


@audit_app.command("log")
def audit_log(
    ctx: typer.Context,
    aid: str,
    follow: Annotated[bool, typer.Option("--follow", help="Keep printing until the audit ends. Ctrl-C stops following only.")] = False,
) -> None:
    """Print an audit's run log: its last 64 KiB, or with --follow, everything as it is written."""
    cursor = None
    try:
        state = _mentat_state(ctx)
        while True:
            page = service.audit_log(state, aid, cursor)
            typer.echo(page["text"], nl=False)
            cursor = page["next"]
            if page["done"] or not follow:
                return
            time.sleep(1)
    except KeyboardInterrupt:
        return
    except _USER_ERRORS as exc:
        _error(exc, False)


@audit_app.command("status")
def audit_status(ctx: typer.Context, aid: str, output_json: JsonOutput = False) -> None:
    """Show an audit's status, phase, jobs and usage."""
    _show(output_json, lambda: service.audit_get(_mentat_state(ctx), aid))


@audit_app.command("cancel")
def audit_cancel(ctx: typer.Context, aid: str, output_json: JsonOutput = False) -> None:
    """Ask a running audit to stop. Repeating the request is harmless."""
    _show(output_json, lambda: service.audit_cancel(_mentat_state(ctx), aid))


@audit_app.command("result")
def audit_result(ctx: typer.Context, aid: str, output_json: JsonOutput = False) -> None:
    """Show a completed audit's rules, their outcomes and their decisions."""
    _show(output_json, lambda: service.audit_result(_mentat_state(ctx), aid))


@audit_app.command("list")
def audit_list(ctx: typer.Context, wid: str) -> None:
    """List a workspace's audits, newest first."""
    try:
        audits = service.audit_list(_mentat_state(ctx), wid)
    except _USER_ERRORS as exc:
        _error(exc, False)
        return
    for audit in audits:
        typer.echo(f"{audit['auditId']}  {audit['status']}  {audit['createdAt']}")


@audit_app.command("compare")
def audit_compare(ctx: typer.Context, a: str, b: str, output_json: JsonOutput = False) -> None:
    """Compare two completed audits rule by rule and by input. Exit 0 when everything matches, 1 otherwise."""
    try:
        result = service.audit_compare(_mentat_state(ctx), a, b)
    except _USER_ERRORS as exc:
        finish({"status": "violation", "detail": str(exc)}, output_json)
        return
    same = result["inputs"]["same"] and all(rule["same"] for rule in result["rules"])
    if not output_json:
        for rule in result["rules"]:
            typer.echo(f"{rule['obligationId']}  {'same' if rule['same'] else 'differs'}")
        if result["inputs"]["differences"]:
            typer.echo(f"Inputs differ  {', '.join(result['inputs']['differences'])}")
    finish({"status": "pass" if same else "violation", **result}, output_json)


def _newest_session(state: Path, repo: Path) -> str:
    sessions = service.autonomy_list(state, repo)["sessions"]
    if not sessions:
        raise ValueError("Session not found")
    return sessions[0]["sessionId"]


@autonomy_app.command("init")
def autonomy_init(
    ctx: typer.Context,
    repo: Repo,
    merge_policy: Annotated[str, typer.Option(help="Merge enforcement: github-protected or controller-private.")] = "github-protected",
    trust_configured_checks: Annotated[bool, typer.Option(help="Trust the reviewed configured checks as mandatory gates.")] = False,
    output_json: JsonOutput = False,
) -> None:
    """Pin this repository's autonomy policy once, and write .mentat/workspace.json when it is missing."""
    from .bridge import Bridge

    def action() -> dict:
        state = _mentat_state(ctx)
        with Bridge(state).audit_guard():
            return service.autonomy_init(state, repo, merge_policy, trust_configured_checks)

    _show(output_json, action)


def _start(ctx: typer.Context, repo: Path, session: str | None, *, resume: bool, backend: str, time_limit: int,
           cost_cap: float | None, spec_surface: str | None, wait: bool, output_json: bool) -> None:
    """Queue one run, or resume a session, and print its snapshot; with --wait, follow it to its exit code."""
    from .bridge import Bridge

    try:
        state = _mentat_state(ctx)
        if resume and session is None:
            session = _newest_session(state, repo)
        rid = uuid4().hex
        snapshot = service.autonomy_start(state, rid, repo, session=session, spec_surface=spec_surface, seconds=time_limit,
                                          backend=backend, cost_cap=cost_cap, runner_guard=Bridge(state).audit_guard)
        if not wait:
            _report(snapshot, output_json)
            return
        code = _wait(state, rid, output_json, autonomy=True)
    except _USER_ERRORS as exc:
        _error(exc, output_json)
        return
    raise typer.Exit(code)


@autonomy_app.command("run")
def autonomy_run(
    ctx: typer.Context,
    repo: Repo,
    backend: Annotated[Literal["claude", "codex", "responses"],
                       typer.Option(help="Claude (ant sign-in), Codex (ChatGPT plan) or responses (OpenAI API key).")] = "claude",
    time_limit: Annotated[int, typer.Option("--time", help="Time limit in seconds, 60 to 7200.")] = 3600,
    cost_cap: Annotated[float | None,
                        typer.Option("--cost-cap", help="Dollar cap: 1 to 50 for --backend claude, 0.50 to 50 for --backend responses.")] = None,
    spec_surface: Annotated[str | None,
                            typer.Option(help="Repo-relative tracked path of a spec surface to review without agent file edits.")] = None,
    wait: Annotated[bool, typer.Option("--wait", help="Print events and exit with the run's exit code.")] = False,
    output_json: JsonOutput = False,
) -> None:
    """Start an autonomous session on the repository. The run is queued and keeps going after this command exits."""
    _start(ctx, repo, None, resume=False, backend=backend, time_limit=time_limit, cost_cap=cost_cap,
           spec_surface=spec_surface, wait=wait, output_json=output_json)


@autonomy_app.command("resume")
def autonomy_resume(
    ctx: typer.Context,
    repo: Repo,
    session: Annotated[str | None, typer.Option(help="Session to resume. Defaults to the newest.")] = None,
    backend: Annotated[Literal["claude", "codex", "responses"],
                       typer.Option(help="Claude (ant sign-in), Codex (ChatGPT plan) or responses (OpenAI API key).")] = "claude",
    time_limit: Annotated[int, typer.Option("--time", help="Time limit in seconds, 60 to 7200.")] = 3600,
    cost_cap: Annotated[float | None,
                        typer.Option("--cost-cap", help="Dollar cap: 1 to 50 for --backend claude, 0.50 to 50 for --backend responses.")] = None,
    wait: Annotated[bool, typer.Option("--wait", help="Print events and exit with the run's exit code.")] = False,
    output_json: JsonOutput = False,
) -> None:
    """Resume a session on its pinned source and policy. Its earlier attempts and findings are kept."""
    _start(ctx, repo, session, resume=True, backend=backend, time_limit=time_limit, cost_cap=cost_cap,
           spec_surface=None, wait=wait, output_json=output_json)


@autonomy_app.command("status")
def autonomy_status(
    ctx: typer.Context,
    repo: Repo,
    session: Annotated[str | None, typer.Option(help="Session ID. Defaults to the newest.")] = None,
    resource: Annotated[str | None,
                        typer.Option(help="Page one record kind: requirements, claims, jobs, findings, decisions, evidence or inventory.")] = None,
    offset: Annotated[int, typer.Option(help="First record of the page, with --resource.")] = 0,
    output_json: JsonOutput = False,
) -> None:
    """Show a session's status and counts, or with --resource, one page of its records."""
    if resource is None and offset:
        raise typer.BadParameter("--offset applies to --resource")

    def action() -> dict:
        state = _mentat_state(ctx)
        selected = session or _newest_session(state, repo)
        if resource is None:
            return service.autonomy_status(state, repo, selected)
        return service.autonomy_records(state, repo, selected, resource, offset)

    _show(output_json, action)


@autonomy_app.command("list")
def autonomy_list(ctx: typer.Context, repo: Repo, output_json: JsonOutput = False) -> None:
    """List a repository's runs and sessions, newest first."""
    _show(output_json, lambda: service.autonomy_list(_mentat_state(ctx), repo))


@autonomy_app.command("log")
def autonomy_log(
    ctx: typer.Context,
    rid: Annotated[str, typer.Argument(help="Run ID.")],
    follow: Annotated[bool, typer.Option("--follow", help="Keep printing until the run ends. Ctrl-C stops following only.")] = False,
) -> None:
    """Print a run's log: its last 64 KiB, or with --follow, everything as it is written."""
    cursor = None
    try:
        state = _mentat_state(ctx)
        while True:
            page = service.autonomy_log(state, rid, cursor)
            typer.echo(page["text"], nl=False)
            cursor = page["next"]
            if page["done"] or not follow:
                return
            time.sleep(1)
    except KeyboardInterrupt:
        return
    except _USER_ERRORS as exc:
        _error(exc, False)


@autonomy_app.command("cancel")
def autonomy_cancel(ctx: typer.Context, rid: Annotated[str, typer.Argument(help="Run ID.")]) -> None:
    """Stop a run. A running run is interrupted once and its session pauses; a queued run is canceled."""
    _show(False, lambda: service.autonomy_cancel(_mentat_state(ctx), rid))


@autonomy_app.command("feedback")
def autonomy_feedback(
    ctx: typer.Context,
    repo: Repo,
    session: Annotated[str, typer.Option(help="Session ID.")],
    message: Annotated[str, typer.Argument(help="Feedback for the session's next resume.")],
) -> None:
    """Record feedback in a session's ledger for its next resume. It never changes the decision journal."""
    _show(False, lambda: service.autonomy_feedback(_mentat_state(ctx), repo, session, uuid4().hex, message))


@cohort_app.command("import")
def cohort_import(
    ctx: typer.Context,
    folder: Annotated[Path, typer.Argument(exists=True, file_okay=False,
                                           help="Cohort folder: control/ and hexadecimal case folders.")],
    wid: Annotated[str, typer.Option("--workspace", help="Workspace whose approved scope the cohort runs.")],
    output_json: JsonOutput = False,
) -> None:
    """Import a blind cohort for a workspace's approved scope, under a new cohort ID."""
    _show(output_json, lambda: service.cohort_import(_mentat_state(ctx), uuid4().hex, wid, folder.resolve()))


@cohort_app.command("start")
def cohort_start(
    ctx: typer.Context,
    cid: Annotated[str, typer.Argument(help="Cohort ID from cohort import.")],
    backend: Annotated[Literal["claude", "codex", "responses"],
                       typer.Option(help="Claude (ant sign-in), Codex (ChatGPT plan) or responses (OpenAI API key).")] = "claude",
    time_limit: AuditTime = 1800,
    cost_cap: Annotated[float | None,
                        typer.Option("--cost-cap", help="Dollar cap: 1 to 50 for --backend claude, 0.50 to 50 for --backend responses.")] = None,
    wait: Annotated[bool, typer.Option("--wait", help="Follow each case in order. Exit 0 when finished, 1 when stopped, 2 on error.")] = False,
    output_json: JsonOutput = False,
) -> None:
    """Start a cohort's runs: the control first, then each case in order."""
    from .bridge import Bridge

    try:
        state = _mentat_state(ctx)
        started = service.cohort_start(state, cid, backend, time_limit, cost_cap=cost_cap,
                                       runner_guard=Bridge(state).audit_guard)
        if not wait:
            _report(started, output_json)
            return
        for case in started["cases"]:
            _wait(state, case["auditId"], output_json)
        finished = service.cohort_get(state, cid)
        _report(finished, output_json)
    except _USER_ERRORS as exc:
        _error(exc, output_json)
        return
    raise typer.Exit({"finished": 0, "stopped": 1}.get(finished["status"], 2))


@cohort_app.command("get")
def cohort_get(ctx: typer.Context, cid: Annotated[str, typer.Argument(help="Cohort ID.")],
               output_json: JsonOutput = False) -> None:
    """Show a cohort's status, its cases and the control's stop, if any."""
    _show(output_json, lambda: service.cohort_get(_mentat_state(ctx), cid))


@rule_app.command("decide")
def rule_decide(
    ctx: typer.Context,
    aid: str,
    obligation: str,
    choice: Literal["approve", "suggest", "unresolved"],
    reason: Annotated[str | None, typer.Option(help="Why. Required for suggest.")] = None,
) -> None:
    """Record approve, suggest or unresolved for one rule of a completed audit. Needs a terminal."""
    try:
        _require_terminal()
        state = _mentat_state(ctx)
        request = uuid4().hex
        review = service.prepare(state, None, decisions.RULE_DECISION, request_id=request, action=choice,
                                 reason=reason, target={"auditId": aid, "obligationId": obligation})
        rule = next(item for item in service.audit_result(state, aid)["rules"] if item["obligationId"] == obligation)
        typer.echo(f"{obligation}  {rule['status']}  {rule['statement']}")
        operator_confirm(f"Record {choice} for {obligation} in audit {aid}?")
        service.commit(state, review["token"], request, actor=_CLI_ACTOR)
    except _USER_ERRORS as exc:
        _error(exc, False)
        return
    finish({"status": "pass", "detail": f"Rule {obligation} of audit {aid} recorded as {choice}"}, False)


@intent_app.command("answer")
def intent_answer(
    ctx: typer.Context,
    aid: str,
    question_id: str,
    answer: Annotated[str, typer.Option(help="The answer. Required, at most 2000 characters.")],
) -> None:
    """Record the answer to one question of a completed audit. Needs a terminal."""
    try:
        _require_terminal()
        state = _mentat_state(ctx)
        request = uuid4().hex
        review = service.prepare(state, None, decisions.INTENT_ANSWER, request_id=request, reason=answer,
                                 target={"auditId": aid, "questionId": question_id})
        found = next(item for item in service.audit_result(state, aid)["questions"] if item["questionId"] == question_id)
        typer.echo(f"{question_id}  {found['source']}  {found['question']}")
        typer.echo(f"Answer  {answer}")
        operator_confirm(f"Record this answer to {question_id} in audit {aid}?")
        service.commit(state, review["token"], request, actor=_CLI_ACTOR)
    except _USER_ERRORS as exc:
        _error(exc, False)
        return
    finish({"status": "pass", "detail": f"Answer recorded for {question_id} of audit {aid}"}, False)


@campaign_app.command("show")
def campaign_show(ctx: typer.Context, campaign_id: str, output_json: JsonOutput = False) -> None:
    """Show a campaign's runs, its stop rule and whether Run Again is allowed, with the reason."""
    try:
        result = service.campaign_get(_mentat_state(ctx), campaign_id)
    except _USER_ERRORS as exc:
        _error(exc, output_json)
        return
    if output_json:
        _print(result)
        return
    typer.echo(f"Campaign  {result['campaignId']}")
    for run in result["runs"]:
        exit_code = f"  exitCode {run['exitCode']}" if "exitCode" in run else ""
        typer.echo(f"Run {run['run']}  {run['auditId']}  {run['status']}{exit_code}")
    stop = result["stop"]
    typer.echo("Stop  none" if stop is None else f"Stop  {stop['reason']}  {stop['detail']}")
    again = result["again"]
    if again["allowed"]:
        typer.echo(f"Run Again  allowed, from {again['from']}")
    else:
        typer.echo(f"Run Again  refused  {again.get('detail', 'No run has completed yet.')}")


@app.command("queue")
def queue_entries(ctx: typer.Context, output_json: JsonOutput = False) -> None:
    """List the runner queue in order, across every Mentat state."""
    try:
        listed = service.queue_list(_mentat_state(ctx))
    except _USER_ERRORS as exc:
        _error(exc, output_json)
        return
    if output_json:
        _print(listed)
        return
    if not listed["entries"]:
        typer.echo("The runner queue is empty.")
    for entry in listed["entries"]:
        status = "Running" if entry["running"] else "Waiting"
        typer.echo(f"{entry['position']}  {entry['kind']}  {entry.get('label', 'Another Mentat State')}  {status}")


def _secret_commands(group: typer.Typer, name: str, label: str, prompt: str) -> None:
    """The set, clear and status commands of one Keychain secret. The value comes from stdin or a hidden prompt, never argv."""

    @group.command("set", help=f"Store the {label} in the Keychain. Reads one line from stdin; a terminal is prompted without echo.")
    def secret_set() -> None:
        try:
            value = getpass.getpass(prompt) if sys.stdin.isatty() else sys.stdin.readline()
            _print(service.set_secret(name, value.strip()))
        except _USER_ERRORS as exc:
            _error(exc, True)

    @group.command("clear", help=f"Remove the {label} from the Keychain. Clearing an unset {label} is harmless.")
    def secret_clear() -> None:
        try:
            _print(service.clear_secret(name))
        except _USER_ERRORS as exc:
            _error(exc, True)

    @group.command("status", help=f"Show whether the {label} is set and its last four characters. It is never shown.")
    def secret_status() -> None:
        try:
            _print(service.secret_status(name))
        except _USER_ERRORS as exc:
            _error(exc, True)


_secret_commands(api_key_app, "openai", "OpenAI API key", "OpenAI API key: ")
_secret_commands(notion_token_app, "notion", "Notion token", "Notion token: ")
