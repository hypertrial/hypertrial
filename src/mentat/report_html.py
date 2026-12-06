"""The `.mentat/report.html` page: a static view of `.mentat/report.json`, built only from that JSON."""

import base64
import hashlib
import html
import urllib.parse
from collections.abc import Callable

_CSS = """
:root { color-scheme: light dark; --bg: #fbfbfa; --fg: #1d1d1b; --muted: #66665f; --card: #ffffff; --line: #d9d9d3; --accent: #2456a6; }
@media (prefers-color-scheme: dark) { :root { --bg: #161615; --fg: #ecece8; --muted: #a3a39b; --card: #222220; --line: #3a3a36; --accent: #8ab4ff; } }
body { margin: 0 auto; max-width: 52rem; padding: 1rem; font: 16px/1.5 system-ui, sans-serif; background: var(--bg); color: var(--fg); overflow-wrap: anywhere; }
h1 { font-size: 1.5rem; margin: 0 0 .25rem; } h2 { font-size: 1.2rem; margin: 2rem 0 .5rem; border-bottom: 1px solid var(--line); }
h3 { font-size: 1rem; margin: 0 0 .25rem; }
.meta, .muted { color: var(--muted); font-size: .9rem; }
.card { background: var(--card); border: 1px solid var(--line); border-radius: .5rem; padding: .75rem 1rem; margin: .5rem 0; list-style: none; }
ul.reqs { padding: 0; margin: 0 0 1rem; }
.tag { display: inline-block; border: 1px solid var(--line); border-radius: .25rem; padding: 0 .35rem; font-size: .8rem; color: var(--muted); }
pre { background: var(--bg); border: 1px solid var(--line); border-radius: .375rem; padding: .5rem; white-space: pre-wrap; }
button { font: inherit; padding: .25rem .75rem; border-radius: .375rem; border: 1px solid var(--line); background: var(--card); color: var(--fg); }
a { color: var(--accent); } summary { cursor: pointer; }
"""
_COPY = ("document.querySelectorAll('[data-copy]').forEach(function (b) { b.addEventListener('click', function () {"
         " if (navigator.clipboard) navigator.clipboard.writeText(b.parentNode.querySelector('pre').textContent); }); });")


def _hash(text: str) -> str:
    """The CSP source for an inline block: its exact text, hashed."""
    return "'sha256-" + base64.b64encode(hashlib.sha256(text.encode("utf-8")).digest()).decode() + "'"


# Only these two inline blocks run; their hashes are the only inline sources the page allows.
_CSP = (f"default-src 'none'; style-src {_hash(_CSS)}; script-src {_hash(_COPY)}; base-uri 'none'; "
        "form-action 'none'")


def _s(value: object) -> str:
    """Display text for a JSON value: strings and numbers show, anything else is empty."""
    if isinstance(value, bool):
        return ""
    if isinstance(value, (int, float)):
        return str(value)
    return value if isinstance(value, str) else ""


def _e(value: object) -> str:
    return html.escape(_s(value), quote=True)


def _dict(value: object) -> dict:
    return value if isinstance(value, dict) else {}


def _items(value: object) -> list:
    return value if isinstance(value, list) else []


def _dicts(value: object) -> list[dict]:
    return [item for item in _items(value) if isinstance(item, dict)]


def _safe_path(path: str) -> bool:
    """A relative path with no scheme, no backslash, no angle bracket, no control character, and no ., .., or .git
    segment. The scrub placeholder <path> therefore never links."""
    return (bool(path) and path.isprintable() and not set(":\\<>") & set(path) and not path.startswith("/")
            and all(part not in ("", ".", "..", ".git") for part in path.split("/")))


def _tokens(value: object) -> str:
    return str(value) if type(value) is int and value >= 0 else "unknown"


def _money(value: object) -> str:
    if isinstance(value, bool) or not isinstance(value, (int, float)):
        return "unknown"
    try:
        return f"${value:.2f}"
    except (OverflowError, ValueError):  # an integer too large for a float
        return "unknown"


def _file(value: object) -> str:
    """A path or path:line as escaped text, linked to ../path when the path is safe; the line stays text.

    A value that is not a string is no location at all, so it renders as nothing.
    """
    if not isinstance(value, str):
        return ""
    text = value
    path, sep, line = text.rpartition(":")
    if not (sep and line.isdecimal()):
        path = text
    label = html.escape(text, quote=True)
    if not _safe_path(path):
        return label
    href = html.escape("../" + urllib.parse.quote(path), quote=True)
    return f'<a href="{href}">{label}</a>'


def _question(item: dict) -> str:
    # The pre holds the exact heading to paste into .mentat/intent.md, so the page works without script.
    paste = f"## {_s(item.get('id'))}\n\n"
    answer = _s(item.get("answer"))
    shown = f"<p>Answer: {_e(answer)}</p>" if answer else ""
    return (f'<article class="card"><h3>{_e(item.get("id"))}</h3><p>{_e(item.get("question"))}</p>'
            f'<p class="meta">source: {_e(item.get("source"))}</p>{shown}'
            '<p class="meta">Paste this heading into .mentat/intent.md, then write your answer under it.</p>'
            f'<pre>{html.escape(paste, quote=True)}</pre><button type="button" data-copy>Copy</button></article>')


def _requirements(requirements: list[dict], empty: Callable[[str], str]) -> str:
    areas: dict[str, list[str]] = {}
    for req in requirements:
        cites = ", ".join(_file(c) for c in _items(req.get("citations")) if isinstance(c, str) and c)
        line = f'<li class="card"><span class="tag">{_e(req.get("origin"))}</span> {_e(req.get("statement"))}'
        if cites:
            line += f'<br><span class="meta">{cites}</span>'
        areas.setdefault(_s(req.get("area")) or "other", []).append(line + "</li>")
    if not areas:
        return empty("No requirements found")
    return "".join(f"<h3>{_e(area)}</h3><ul class=\"reqs\">{''.join(items)}</ul>" for area, items in areas.items())


def render(report: dict) -> str:
    """The page for a parsed report.json. Every value is untrusted: it is shown as escaped text, never as markup."""
    report = _dict(report)
    repo, verdict, cost = _dict(report.get("repo")), _dict(report.get("verdict")), _dict(report.get("cost"))
    bugs, questions = _dicts(report.get("bugs")), _dicts(report.get("questions"))
    gaps = _dicts(report.get("gaps"))
    stop = _s(report.get("stop"))
    codex = _s(report.get("backend")) == "codex"  # a plan has no dollar cap: show the tokens used instead
    spend = f"{_tokens(cost.get('tokens'))} tokens" if codex else f"{_money(cost.get('spent'))} of {_money(cost.get('cap'))} cap"
    partial = _s(report.get("status")) == "partial"

    def empty(text: str) -> str:  # a partial report did not finish, so an empty section is not a clean result
        return f'<p class="muted">{text} before the analysis finished.</p>' if partial else f'<p class="muted">{text}.</p>'
    head = _e(_s(repo.get("head"))[:7])
    commit = f"{head} · uncommitted changes included" if repo.get("uncommitted") is True else head
    bug_html = "".join(
        f'<article class="card"><h3>{_e(bug.get("id"))}</h3><p>{_e(bug.get("summary"))}</p>'
        f'<p class="meta">{_file(bug.get("location")) or "no verified location"}</p>'
        f'<p class="meta">requirement {_e(bug.get("requirement_id"))}</p></article>'
        for bug in bugs) or empty("No confirmed bugs found")
    gap_html = "".join(f'<li><span class="tag">{_e(gap.get("source"))}</span> {_e(gap.get("summary"))}</li>'
                       for gap in gaps)
    return "".join([
        "<!doctype html>\n<html lang=\"en\"><head><meta charset=\"utf-8\">",
        "<meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">",
        f"<meta http-equiv=\"Content-Security-Policy\" content=\"{_CSP}\">",
        "<meta name=\"referrer\" content=\"no-referrer\">",
        f"<title>Mentat report: {_e(repo.get('name'))}</title><style>{_CSS}</style></head><body>",
        "<header>", f"<h1>{_e(repo.get('name'))}</h1>",
        f"<p class=\"meta\">{commit}</p>",
        f"<p>Status: {_e(report.get('status'))}{f' ({_e(stop)})' if stop else ''}</p>",
        f"<p class=\"meta\">Generated {_e(report.get('generated_at'))}</p>",
        f"<p class=\"meta\">{'Used' if codex else 'Spent'} {spend}</p>",
        "</header>",
        f"<section><h2>Verdict</h2><p>{_e(verdict.get('summary'))}</p></section>",
        f"<section><h2>Bugs</h2>{bug_html}</section>",
        "<section><h2>Questions</h2>",
        "".join(_question(q) for q in questions) or empty("No questions found"),
        "</section>",
        f"<section><h2>Requirements</h2>{_requirements(_dicts(report.get('requirements')), empty)}</section>",
        f"<section><details><summary>Gaps ({len(gaps)})</summary><ul>{gap_html}</ul></details></section>",
        f"<script>{_COPY}</script></body></html>\n",
    ])
