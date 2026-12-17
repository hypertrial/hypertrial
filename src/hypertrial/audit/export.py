"""The export of a published report: a self-contained HTML page and the JSON it was made from, under the state directory.

Both files are written once, at publication, with the owner-only permissions of a state record. The page loads nothing and
runs nothing: every string an agent or the repository produced is escaped before it is placed in the markup.
"""

import html
import json
import shutil
from pathlib import Path

from pydantic import ValidationError

from ..canonical import decode_json, digest, json_bytes
from ..state import write_record
from .records import (
    DIGEST,
    Assumption,
    CasVersion,
    Check,
    Claim,
    FasVersion,
    Finding,
    Gap,
    Guidance,
    NativeRun,
    Obligation,
    Observed,
    Replay,
    Report,
    RunRecord,
    SidedSource,
    Source,
    TraceBody,
    same_outcome,
    uncompared,
)
from .report import ranked_gaps
from .store import MAX_RECORD, Store

REPORTS = "reports"
HTML_NAME = "report.html"
JSON_NAME = "report.json"
# The record kinds a report's dependency walk reaches. Their fields tell them apart, so a record validates as one kind.
KINDS = (
    Assumption,
    Claim,
    CasVersion,
    Obligation,
    FasVersion,
    Check,
    RunRecord,
    NativeRun,
    Finding,
    Guidance,
    Gap,
    Replay,
    Report,
)
KINDS_BY_NAME = {kind.__name__: kind for kind in KINDS}


def html_path(state: Path, audit_id: str) -> Path:
    return state / REPORTS / audit_id / HTML_NAME


def linked_records(store: Store, report: Report) -> dict[str, dict]:
    """Every record the report depends on, transitively, as the JSON it is stored as, and the replays of those runs. A replay
    is not a dependency of the report, so it is found through its run."""
    found: dict[str, dict] = {}
    pending = list(report.depends)
    while pending:
        name = pending.pop()
        if name in found:
            continue
        data = store.read_json(name)
        found[name] = data
        pending.extend(data.get("depends", []))
    for name, replay in store.replays():
        if replay.run in found and name not in found:
            found[name] = store.read_json(name)
    return found


def _text(value: object) -> str:
    return html.escape(str(value))


def _json(value: object) -> str:
    return html.escape(json.dumps(value, ensure_ascii=False, indent=2))


def _pairs(run: dict) -> str:
    """A relation run's pairs: the value each side observed, and whether the two are the same. A pair with a side not reached,
    or one that compares no value (a raise, a value with no digest, two nulls), is not compared."""
    seen = {item["observation"]: item for item in run.get("observations", [])}
    rows = []
    for pair in run.get("pairs", []):
        left, right = seen.get(pair["left"]), seen.get(pair["right"])
        if left is None or right is None:
            shown, verdict = "one side was not reached", "not compared"
        else:
            sides = Observed.model_validate(left), Observed.model_validate(right)
            shown = f"<code>{_json(left['observed'])}</code> and <code>{_json(right['observed'])}</code>"
            if uncompared(*sides):
                verdict = "not compared"
            else:
                verdict = "same" if same_outcome(*sides) else "differs"
        rows.append(
            f"<li><code>{_text(pair['left'])}</code> and <code>{_text(pair['right'])}</code>: {shown}, {verdict}</li>"
        )
    return f"<h4>Compared pairs</h4><ul>{''.join(rows)}</ul>" if rows else ""


def _replays(replays: list[tuple[str, Replay]]) -> str:
    """The replays of a run, newest last: each one's outcome, and its first observation or proof difference when it differs.
    Only an outcome or environment difference leaves the observations matching, and the words say which."""
    rows = []
    for name, replay in replays:
        first = next((item for item in replay.differences if item.field is None), None)
        if replay.unavailable is not None:
            outcome = f"could not run: {_text(replay.unavailable)}"
        elif first is not None:
            outcome = (
                f"differs; first difference <code>{_json(first.model_dump(mode='json'))}</code>"
            )
        elif replay.differences:
            kind = (
                "outcome"
                if any(item.field == "outcome" for item in replay.differences)
                else "environment"
            )
            outcome = f"{kind} differs; observations match"
        else:
            outcome = "matched the recorded run"
        rows.append(f'<li>Replay <span class="digest">{_text(name)}</span>: {outcome}</li>')
    return f"<h4>Replays</h4><ul>{''.join(rows)}</ul>" if rows else ""


def _trace_steps(store: Store, run_name: str) -> int:
    """The number of steps in a run's trace check; a proof has none."""
    body = store.get(store.get(run_name, RunRecord).check, Check).body
    return len(body.steps) if isinstance(body, TraceBody) else 0


def _evidence(
    store: Store,
    name: str,
    obligation: str,
    replays: dict[str, list[tuple[str, Replay]]],
    *,
    label: str = "Run",
) -> str:
    """One linked run, with its comparisons, its replays and complete stored records."""
    try:
        run = store.read_json(name)
    except (OSError, ValueError):
        return (
            f"<details><summary>Run {_text(name)}</summary><p>Run record unavailable.</p></details>"
        )
    if "command" in run:  # a native run: the target's own tests, not a check of the obligation
        words = {"passed": "passed", "failed": "failed"}.get(
            str(run.get("outcome")), "could not be run"
        )
        return (
            f"<details><summary>The target's own tests {words}</summary>"
            f"<p>Run {_text(name)} · command <code>{_text(' '.join(run['command']))}</code></p>"
            f"<h4>Complete run record and tool provenance</h4><pre>{_json(run)}</pre></details>"
        )
    check_digest = run.get("check")
    check = None
    if isinstance(check_digest, str):
        try:
            check = store.read_json(check_digest)
        except (OSError, ValueError):
            pass
    # A shared trace can pass one obligation and fail another. Keep the full
    # record below, but only call out mismatches that test this result.
    relevant = {
        step["id"]
        for step in (check or {}).get("body", {}).get("steps", [])
        if obligation in step["expect"]["obligations"]
    }
    observations = []
    for observation in run.get("observations", []):
        if observation.get("matched") is False and observation.get("step") in relevant:
            observations.append(
                f"<li><strong>Step {_text(observation.get('step', 'unknown'))}, "
                f"observation {_text(observation.get('observation', 'unknown'))}</strong>"
                f"<dl><dt>Expected</dt><dd><code>{_json(observation.get('expected'))}</code></dd>"
                f"<dt>Observed</dt><dd><code>{_json(observation.get('observed'))}</code></dd></dl></li>"
            )
    mismatches = "".join(observations)
    if mismatches:
        mismatches = f"<h4>Recorded mismatches</h4><ul>{mismatches}</ul>"
    unattempted = run.get("unattempted", [])
    unreached = (
        "<h4>Unreached steps</h4><ul>"
        + "".join(f"<li>{_text(step)}</li>" for step in unattempted)
        + "</ul>"
        if unattempted
        else ""
    )
    check_record = (
        f"<pre>{_json(check)}</pre>" if check is not None else "<p>Check record unavailable.</p>"
    )
    return (
        f"<details><summary>{label} {_text(name)} · {_text(run.get('outcome', 'unknown'))}</summary>"
        f"<p>Revision: <code>{_text(run.get('revision', 'unknown'))}</code><br>"
        f"Check: <code>{_text(check_digest or 'unavailable')}</code></p>"
        f"{mismatches}{_pairs(run)}{_replays(replays.get(name, []))}{unreached}"
        f"<h4>Complete run record and tool provenance</h4><pre>{_json(run)}</pre>"
        f"<h4>Complete check and trace or proof</h4>{check_record}</details>"
    )


def _rejected(store: Store, name: str, replays: dict[str, list[tuple[str, Replay]]]) -> str:
    """One rejected finding: its obligation, its proposed verdict and statement, each review with its reason, and its runs."""
    finding = store.get(name, Finding)
    reviews = "".join(
        f"<li><strong>{_text(critique.agent)}</strong>"
        + (f" · blind review, assessed {_text(critique.assessed)}" if critique.blind else "")
        + f" · {_text(critique.verdict)}: {_text(critique.notes)}</li>"
        for critique in finding.critiques
    )
    evidence = "".join(
        _evidence(
            store,
            run,
            finding.obligation,
            replays,
            label="Reproduction run" if run == finding.reproduction else "Run",
        )
        for run in finding.runs
    )
    return (
        f"<article><h3>{_text(finding.obligation)}</h3>"
        f"<p><strong>Proposed {_text(finding.verdict)}</strong> · {_text(finding.state)} · "
        f'<span class="digest">Finding {_text(name)}</span></p>'
        f"<p>{_text(finding.statement)}</p>"
        f"<h4>Reviews</h4><ul>{reviews}</ul>"
        f"<h4>Technical evidence</h4>{evidence}</article>"
    )


def _place(source: Source) -> str:
    """A source as its path, with its line range when it has one."""
    return (
        source.path
        if source.lines is None
        else f"{source.path}:{source.lines[0]}-{source.lines[1]}"
    )


def _sides(sources: list[SidedSource]) -> str:
    """A disputed question's sources grouped by side: side a, then side b, then the sources whose side was not recorded,
    so a report published before sides were recorded still shows its sources."""
    lines = []
    for side, label in (("a", "One side"), ("b", "The other"), (None, "Side not recorded")):
        places = [source for source in sources if source.side == side]
        if places:
            names = ", ".join(f"<code>{_text(_place(source))}</code>" for source in places)
            lines.append(f"<p>{label}: {names}</p>")
    return "".join(lines)


def _number(value: float) -> str:
    """A count or a number of seconds in plain words: whole numbers without a trailing zero, shared counts to two places."""
    return f"{value:.2f}".rstrip("0").rstrip(".")


def _cost_table(report: Report) -> str:
    """Cost by obligation: each result's cost, the unattributed remainder, and the total of both."""
    lines = [(row.obligation, row.cost.model_dump()) for row in report.results]
    lines.append(("Not tied to an obligation", report.unattributed.model_dump()))
    total = {field: sum(values[field] for _, values in lines) for field in lines[0][1]}

    def cells(values: dict) -> str:
        return (
            f"<td>${values['dollars']:.2f}</td><td>{_number(values['model_calls'])}</td>"
            f"<td>{_number(values['checker_runs'])}</td><td>{values['seconds']:.0f}</td>"
        )

    body = "".join(
        f'<tr><th scope="row">{_text(name)}</th>{cells(values)}</tr>' for name, values in lines
    )
    return (
        "<table><thead><tr><th>Obligation</th><th>Dollars</th><th>Model calls</th>"
        f"<th>Checker runs</th><th>Seconds</th></tr></thead><tbody>{body}</tbody>"
        f'<tfoot><tr><th scope="row">Total</th>{cells(total)}</tr></tfoot></table>'
    )


def page(store: Store, report: Report, digest: str) -> str:
    replays: dict[str, list[tuple[str, Replay]]] = {}
    for name, replay in store.replays():  # one journal read, indexed by the run each replay checks
        replays.setdefault(replay.run, []).append((name, replay))
    findings = [(name, store.get(name, Finding)) for name in report.findings]
    gaps = [
        (name, store.get(name, Gap), cornerstone, affected)
        for name, cornerstone, affected in ranked_gaps(store, report)
    ]
    current = [row for row in report.results if row.fresh]
    historical = [row for row in report.results if not row.fresh]
    counts = (
        ("Supported bugs", sum(row.result == "bug" for row in current)),
        ("Established", sum(row.result == "established" for row in current)),
        ("Model results with gaps", sum(row.result == "model_result_with_gap" for row in current)),
        ("Gap outcomes", sum(row.result == "gap" for row in current)),
        ("Separate gap records", len(gaps)),
        ("Historical or stale results", len(historical)),
    )
    tally = "".join(f"<li><strong>{count}</strong> {_text(label)}</li>" for label, count in counts)

    def rows(items):
        cards = []
        for row in items:
            linked_findings = [
                (name, item) for name, item in findings if item.obligation == row.obligation
            ]
            runs = list(
                dict.fromkeys(
                    [*row.replay, *(name for _, item in linked_findings for name in item.runs)]
                )
            )
            fixes = {
                item.finding: item for item in (store.get(name, Guidance) for name in row.guidance)
            }
            descriptions = "".join(
                f"<li><strong>{_text(item.verdict)} · {_text(item.state)}</strong>: "
                f'{_text(item.statement)} <span class="digest">Finding {_text(name)}</span>'
                + (
                    f" Smallest reproduction {_text(item.reduced)}: "
                    f"{_trace_steps(store, item.reduced)} of {_trace_steps(store, item.reproduction)} steps."
                    if item.reduced and item.reproduction
                    else ""
                )
                + (
                    f"<p><strong>Proposed fix (not applied)</strong> · requirement {_text(row.obligation)} · "
                    f"witness run <code>{_text(fixes[name].witness)}</code></p><p>{_text(fixes[name].proposal)}</p>"
                    if name in fixes
                    else ""
                )
                + "</li>"
                for name, item in linked_findings
            )
            finding_html = f"<h4>Findings</h4><ul>{descriptions}</ul>" if descriptions else ""
            limits = "".join(f"<li>{_text(limit)}</li>" for limit in row.limits)
            reproductions = {item.reproduction for _, item in linked_findings if item.reproduction}
            smallest = {item.reduced for _, item in linked_findings if item.reduced}
            evidence = "".join(
                _evidence(
                    store,
                    name,
                    row.obligation,
                    replays,
                    label="Smallest reproduction run"
                    if name in smallest
                    else "Reproduction run"
                    if name in reproductions
                    else "Run",
                )
                for name in runs
            )
            if not evidence:
                evidence = "<p>No linked runs were recorded for this result.</p>"
            conflicting = "".join(
                _evidence(store, name, row.obligation, replays) for name in row.conflicts
            )
            conflict_html = f"<h4>Conflicting evidence</h4>{conflicting}" if conflicting else ""
            disputed = "".join(
                f"<li><strong>{_text(item.question)}</strong>{_sides(item.sources)}</li>"
                for item in row.disputed
            )
            disputed_html = (
                f"<h4>Requirement disputed</h4><p>Its sources disagree about a requirement this bug rests on, "
                f"and no one has settled it. It is still a bug.</p><ul>{disputed}</ul>"
                if disputed
                else ""
            )
            cards.append(
                f"<article><h3>{_text(row.obligation)}</h3>"
                f"<p><strong>{_text(row.result)}</strong> · {_text(row.applicability)} · "
                f"{'current' if row.fresh else 'historical or stale'}</p>"
                f"<dl><dt>Evidence standard</dt><dd>{_text(row.evidence)}</dd>"
                f"<dt>Proof coverage</dt><dd>{_text(row.formal_coverage)}</dd>"
                f"<dt>Run coverage</dt><dd>{_text(row.concrete_coverage)}</dd>"
                f"<dt>Limits</dt><dd><ul>{limits or '<li>none</li>'}</ul></dd></dl>"
                f"{disputed_html}{finding_html}{conflict_html}<h4>Technical evidence</h4>{evidence}</article>"
            )
        return "".join(cards) or "<p>None recorded.</p>"

    gap_items = (
        "".join(
            f"<li><strong>{'Cornerstone · ' if cornerstone else ''}{_text(gap.ref)} · {_text(gap.label)}</strong>: "
            f'{_text(gap.reason)} <span class="digest">Affected claims: {len(affected)} '
            f'({_text(", ".join(affected))})</span> <span class="digest">Gap {_text(name)}</span></li>'
            for name, gap, cornerstone, affected in gaps
        )
        or "<li>None recorded.</li>"
    )
    rejected = (
        "".join(_rejected(store, name, replays) for name in report.rejected) or "<p>None.</p>"
    )
    suspected = (
        "".join(
            f"<li><strong>{_text(item.question)}</strong>"
            f"<p>Sources: {', '.join(f'<code>{_text(_place(source))}</code>' for source in item.sources)}</p>"
            f"<p>Not reproduced because: {_text('; '.join(item.reasons))}</p></li>"
            for item in report.suspected
        )
        or "<li>None recorded.</li>"
    )
    scope = ", ".join(report.scope.paths) or "the whole revision"
    # The server permits static inline CSS; the document remains readable without it.
    style = """<style>
:root {
  color-scheme: light dark; font-family: system-ui, sans-serif; line-height: 1.5;
  --line: light-dark(#dce1ec, #424a60); --panel: light-dark(#f4f6fb, #202840);
  --muted: light-dark(#535e77, #acb7d2); --accent: light-dark(#334d93, #adcaff);
  color: light-dark(#191d38, #eff2ff); background: light-dark(white, #161b2c);
}
body { max-width: 68rem; margin: auto; padding: clamp(1rem, 4vw, 3rem); overflow-wrap: anywhere; }
h1, h2, h3, h4 { line-height: 1.25; letter-spacing: -.025em; margin-bottom: .5rem; }
h1, h3, p { margin-top: 0; } h2 { margin-top: 2rem; font-size: 1.3rem; }
header strong { color: var(--accent); } header p { max-width: 72ch; }
code, pre, .digest { overflow-wrap: anywhere; word-break: break-word; }
pre { white-space: pre-wrap; padding: .8rem; background: var(--panel); border-radius: .4rem; }
ul { padding-left: 1.25rem; }
table { border-collapse: collapse; width: 100%; font-variant-numeric: tabular-nums; }
th, td { text-align: left; padding: .35rem .5rem; border-bottom: 1px solid var(--line); }
.counts { display: grid; grid-template-columns: repeat(3, minmax(0, 1fr)); gap: .6rem; padding: 0; list-style: none; }
.counts li { padding: .75rem; background: var(--panel); border-radius: .5rem; font-size: .9rem; }
.counts strong { display: block; font-size: 1.5rem; font-variant-numeric: tabular-nums; }
article { border: 1px solid var(--line); border-radius: .6rem; padding: 1rem; margin: 1rem 0; }
dt { color: var(--muted); font-size: .875rem; font-weight: 600; } dd { margin: 0 0 .6rem; }
details { border-top: 1px solid var(--line); }
summary { cursor: pointer; color: var(--accent); padding-block: .75rem; }
summary:focus-visible { outline: 2px solid currentColor; outline-offset: 2px; }
.digest, footer { display: block; font-size: .85rem; color: var(--muted); }
@media (max-width: 38rem) { .counts { grid-template-columns: repeat(2, minmax(0, 1fr)); } }
@page { margin: 14mm; }
@media print {
  :root { color-scheme: light; --muted: #333; --accent: #191d38; }
  body { padding: 0; font-size: 10pt; }
  .counts li { border: 1px solid var(--line); }
  h1, h2, h3, h4, dt, summary { break-after: avoid; }
  .counts, article:not(:has(details[open])), footer { break-inside: avoid; }
  pre { font-size: 8pt; }
}
</style>"""
    return (
        '<!doctype html>\n<html lang="en"><head><meta charset="utf-8">'
        '<meta name="viewport" content="width=device-width, initial-scale=1">'
        f"<title>Audit {_text(report.audit)} report</title>{style}</head><body><main>\n"
        f"<header><strong>Hypertrial</strong><h1>Audit report</h1><p>{_text(report.summary)}</p></header>"
        f'<ul class="counts">{tally}</ul>'
        f"<p>Audit {_text(report.audit)} at revision <code>{_text(report.revision)}</code>; "
        f"scope: {_text(scope)}.</p>"
        f"<h2>Current outcomes</h2>{rows(current)}"
        f"<h2>Suspected defect, not reproduced</h2><p>The code and a document disagree here, and no run settled it. "
        f"These are questions for a person, not bugs.</p><ul>{suspected}</ul>"
        f"<h2>Separate gap records</h2><ul>{gap_items}</ul>"
        f"<h2>Historical and stale results</h2><p>These results are retained as context; "
        f"they do not establish the current implementation.</p>{rows(historical)}"
        f"<h2>Rejected findings</h2>{rejected}"
        f"<h2>Cost by obligation</h2>{_cost_table(report)}"
        f"<footer><h2>Report provenance</h2><p>Report digest <code>{_text(digest)}</code><br>"
        f"CAS <code>{_text(report.cas)}</code><br>FAS <code>{_text(report.fas)}</code></p></footer>"
        "</main></body></html>\n"
    )


def remove(state: Path, audit_id: str) -> None:
    """Remove the audit's exported folder, if it has one."""
    shutil.rmtree(state / REPORTS / audit_id, ignore_errors=True)


def _kind(data: dict) -> str:
    """The name of the one record kind the content validates as. Stored kinds differ in their fields, so no record matches two."""
    matches = []
    for kind in KINDS:
        try:
            kind.model_validate(data)
        except ValueError:
            continue
        matches.append(kind.__name__)
    if len(matches) != 1:
        raise ValueError(f"a record matches {matches or 'no record kind'}")
    return matches[0]


def write(state: Path, store: Store, audit_id: str, report: Report, digest: str) -> None:
    """Write the published report's page and JSON, replacing any earlier export of this audit.

    The JSON names the report's digest, lists the stale digests among its records, names the replays of each run it holds, and
    holds each record as its kind and its content. Its digests are the SHA-256 of the canonical content, so verify() can check it
    without the store.
    """
    folder = state / REPORTS / audit_id
    folder.mkdir(parents=True, exist_ok=True)
    records = {digest: store.read_json(digest), **linked_records(store, report)}
    stale = store.stale()
    replays: dict[str, list[str]] = {}
    for name, replay in store.replays():
        if name in records:
            replays.setdefault(replay.run, []).append(name)
    document = {
        "report": digest,
        "stale": sorted(name for name in records if name in stale),
        "replays": replays,
        "records": {name: {"kind": _kind(data), "record": data} for name, data in records.items()},
    }
    write_record(folder / JSON_NAME, json_bytes(document))
    write_record(folder / HTML_NAME, page(store, report, digest).encode())


def _identity(name: str, content: dict) -> str:
    """The checker identity a run names, as the run records carry it: its image, tool versions, harness and checker."""
    tool: dict = content["tool"] if isinstance(content.get("tool"), dict) else {}
    values = {
        "image": content.get("image"),
        "package_version": tool.get("package_version"),
        "package_digest": tool.get("package_digest"),
        "harness_sha256": tool.get("harness_sha256"),
        "checker": tool.get("checker"),
    }
    return f"identity {name!r} {json_bytes(values).decode().rstrip()}"


def _depends(content: dict) -> list[str]:
    """The digests a record names in depends; a malformed list names none."""
    dependencies = content.get("depends", [])
    if not isinstance(dependencies, list):
        return []
    return [name for name in dependencies if isinstance(name, str)]


def verify(path: Path) -> tuple[list[str], int]:
    """Check an exported report.json without a store: each record's digest, each dependency, the report record, the records the
    report does not reach, the replays it names, and which records are stale. Returns the lines to print, the last a summary, and
    how many records are changed, missing, extra or invalid. A file that is not a report export is refused with ValueError."""
    try:
        document = decode_json(path.read_bytes(), limit=MAX_RECORD)
    except ValueError as exc:
        raise ValueError(f"{path} is not a report export: {exc}") from None
    if (
        not isinstance(document, dict)
        or set(document) != {"report", "stale", "replays", "records"}
        or not isinstance(document["report"], str)
        or not DIGEST.fullmatch(document["report"])
        or not isinstance(document["stale"], list)
        or not all(isinstance(name, str) for name in document["stale"])
        or not isinstance(document["replays"], dict)
        or not all(
            isinstance(names, list) and all(isinstance(name, str) for name in names)
            for names in document["replays"].values()
        )
        or not isinstance(document["records"], dict)
    ):
        raise ValueError(f"{path} is not a report export")
    records: dict = document["records"]
    report = document["report"]
    changed: list[str] = []
    invalid: list[str] = []
    missing: dict[str, list[str]] = {}
    identities: list[str] = []
    contents: dict[str, dict] = {}  # the well-formed records by digest
    for name in sorted(records):
        entry = records[name]
        if not (
            isinstance(entry, dict)
            and set(entry) == {"kind", "record"}
            and isinstance(entry["record"], dict)
        ):
            invalid.append(f"invalid {name!r}: not a record with its kind and content")
            continue
        content = contents[name] = entry["record"]
        if digest(json_bytes(content)) != name:
            changed.append(name)
        kind = KINDS_BY_NAME.get(entry["kind"]) if isinstance(entry["kind"], str) else None
        if kind is None:
            invalid.append(f"invalid {name!r}: unknown record kind {entry['kind']!r}")
        else:
            try:
                kind.model_validate(content)
            except ValidationError as exc:
                reason = "; ".join(error["msg"] for error in exc.errors())
                invalid.append(f"invalid {name!r}: {reason}")
        for dependency in _depends(content):
            if dependency not in records:
                missing.setdefault(dependency, []).append(repr(name))
        if entry["kind"] in ("RunRecord", "NativeRun"):
            identities.append(_identity(name, content))
    if report not in records:
        missing.setdefault(report, []).append("the export")
    elif report in contents and (
        records[report]["kind"] != "Report" or contents[report].get("state") != "published"
    ):
        invalid.append(f"invalid {report!r}: the export does not name a published report")
    for names in document["replays"].values():
        for name in names:
            if name not in records:
                missing.setdefault(name, []).append("the export")
    # shortcut: the stale list is not bound by a digest, so verify checks only that each name is a record here, not that it
    # is stale; upgrade when the export signs its stale set.
    stale: list[str] = []
    for name in sorted(document["stale"]):
        if name in records:
            stale.append(name)
        else:
            invalid.append(f"invalid {name!r}: stale, but not a record of this export")
    # The records the report reaches through depends. Any other record is extra, except a replay of a reached run.
    reached: set[str] = set()
    pending = [report]
    while pending:
        name = pending.pop()
        if name in contents and name not in reached:
            reached.add(name)
            pending.extend(_depends(contents[name]))
    extra: list[str] = []
    for name in sorted(contents):
        run = contents[name].get("run")
        if name in reached or (
            records[name]["kind"] == "Replay" and isinstance(run, str) and run in reached
        ):
            continue
        extra.append(f"extra {name!r}")
    lines = [
        *(f"changed {name!r}" for name in changed),
        *(f"missing {name!r} (named by {', '.join(named)})" for name, named in missing.items()),
        *extra,
        *invalid,
        *(f"stale {name!r}" for name in stale),
        *identities,
        f"checked {len(records)} records: {len(changed)} changed, {len(missing)} missing, {len(extra)} extra, "
        f"{len(invalid)} invalid, {len(stale)} stale",
    ]
    return lines, len(changed) + len(missing) + len(extra) + len(invalid)
