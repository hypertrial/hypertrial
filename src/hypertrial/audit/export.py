"""The export of a published report: a self-contained HTML page and the JSON it was made from, under the state directory.

Both files are written once, at publication, with the owner-only permissions of a state record. The page loads nothing and
runs nothing: every string an agent or the repository produced is escaped before it is placed in the markup.
"""

import html
import shutil
from pathlib import Path

from ..canonical import json_bytes
from ..state import write_record
from .records import Finding, Gap, Report
from .store import Store

REPORTS = "reports"
HTML_NAME = "report.html"
JSON_NAME = "report.json"


def html_path(state: Path, audit_id: str) -> Path:
    return state / REPORTS / audit_id / HTML_NAME


def linked_records(store: Store, report: Report) -> dict[str, dict]:
    """Every record the report depends on, transitively, as the JSON it is stored as."""
    found: dict[str, dict] = {}
    pending = list(report.depends)
    while pending:
        name = pending.pop()
        if name in found:
            continue
        data = store.read_json(name)
        found[name] = data
        pending.extend(data.get("depends", []))
    return found


def _table(headers: list[str], rows: list[list[str]]) -> str:
    head = "".join(f"<th>{html.escape(header)}</th>" for header in headers)
    body = "".join(
        "<tr>" + "".join(f"<td>{html.escape(cell)}</td>" for cell in row) + "</tr>" for row in rows
    )
    return f"<table><thead><tr>{head}</tr></thead><tbody>{body}</tbody></table>"


def page(store: Store, report: Report, digest: str) -> str:
    findings = [store.get(name, Finding) for name in report.findings]
    gaps = [store.get(name, Gap) for name in report.gaps]
    results = _table(
        ["Obligation", "Result", "Applicability", "Fresh", "Coverage", "Limits"],
        [
            [
                row.obligation,
                str(row.result),
                row.applicability,
                "yes" if row.fresh else "no",
                row.coverage,
                row.limits,
            ]
            for row in report.results
        ],
    )
    finding_table = _table(
        ["Obligation", "Verdict", "State", "Statement"],
        [
            [item.obligation, str(item.verdict), str(item.state), item.statement]
            for item in findings
        ],
    )
    gap_table = _table(
        ["Reference", "Label", "Reason"],
        [[gap.ref, str(gap.label), gap.reason] for gap in gaps],
    )
    scope = ", ".join(report.scope.paths) or "the whole revision"
    return (
        '<!doctype html>\n<html lang="en"><head><meta charset="utf-8">'
        f"<title>Audit {html.escape(report.audit)} report</title></head><body>\n"
        f"<h1>Audit report</h1>\n<p>{html.escape(report.summary)}</p>\n"
        f"<p>Audit {html.escape(report.audit)} at revision {html.escape(report.revision)}; "
        f"scope: {html.escape(scope)}.</p>\n"
        f"<h2>Results</h2>\n{results}\n<h2>Findings</h2>\n{finding_table}\n"
        f"<h2>Gaps</h2>\n{gap_table}\n<p>Report digest {html.escape(digest)}</p>\n</body></html>\n"
    )


def remove(state: Path, audit_id: str) -> None:
    """Remove the audit's exported folder, if it has one."""
    shutil.rmtree(state / REPORTS / audit_id, ignore_errors=True)


def write(state: Path, store: Store, audit_id: str, report: Report, digest: str) -> None:
    """Write the published report's page and JSON, replacing any earlier export of this audit."""
    folder = state / REPORTS / audit_id
    folder.mkdir(parents=True, exist_ok=True)
    document = {"report": report.model_dump(mode="json"), "records": linked_records(store, report)}
    write_record(folder / JSON_NAME, json_bytes(document))
    write_record(folder / HTML_NAME, page(store, report, digest).encode())
