"""The report page: escaped text only, links only to safe relative paths, and no network. Every input is a fixture."""

import base64
import hashlib
import html
import re
from html.parser import HTMLParser

import pytest

from mentat import local_report, report_html

HOSTILE = '"><img src=x onerror=alert(1)><script>alert(1)</script>'
ESCAPED = "&quot;&gt;&lt;img src=x onerror=alert(1)&gt;&lt;script&gt;alert(1)&lt;/script&gt;"


class Attributes(HTMLParser):
    def __init__(self):
        super().__init__()
        self.values = []  # (tag, attribute, value) for every href and src

    def handle_starttag(self, tag, attrs):
        self.values += [(tag, name, value) for name, value in attrs if name in ("href", "src")]


def attributes(page):
    parser = Attributes()
    parser.feed(page)
    return parser.values


def element(page, tag):
    """The text between one tag pair, which must occur once."""
    match = re.search(rf"<{tag}(?: [^>]*)?>(.*?)</{tag}>", page, re.DOTALL)
    assert match is not None
    return match.group(1)


def hostile_report():
    return {
        "schema_version": 1, "generated_at": HOSTILE, "status": "partial", "stop": HOSTILE,
        "repo": {"name": HOSTILE, "head": HOSTILE, "snapshot": "x", "uncommitted": True},
        "verdict": {"confirmed_bugs": 1, "questions": 1, "gaps": 1, "summary": HOSTILE},
        "bugs": [
            {"id": HOSTILE, "summary": HOSTILE, "requirement_id": HOSTILE, "location": "javascript:alert(1)"},
            {"id": "B-2", "summary": "traversal", "requirement_id": "R-1", "location": "../../etc/passwd:1"},
            {"id": "B-3", "summary": "absolute", "requirement_id": "R-1", "location": "/abs/path:2"},
        ],
        "questions": [{"id": HOSTILE, "question": HOSTILE, "source": HOSTILE, "answer": HOSTILE}],
        "requirements": [{"id": HOSTILE, "area": HOSTILE, "statement": HOSTILE, "origin": HOSTILE,
                          "citations": [HOSTILE, "javascript:alert(1)", "../../etc/passwd", "/abs/path"]}],
        "gaps": [{"source": HOSTILE, "summary": HOSTILE}],
        "cost": {"cap": HOSTILE, "spent": HOSTILE},
    }


def test_hostile_strings_in_every_field_are_escaped_and_make_no_links():
    page = report_html.render(hostile_report())

    assert "<img" not in page and "<script>alert" not in page
    assert page.count(ESCAPED) >= 8
    assert attributes(page) == []  # the hostile citation has angle brackets, so it is text, not a link


def test_a_safe_location_links_to_the_repository_file_and_shows_the_line_as_text():
    report = {"bugs": [{"id": "B-1", "summary": "off by one", "location": "src/app x.py:3"}],
              "requirements": [{"area": "functional", "statement": "s", "origin": "observed",
                                "citations": ["docs/a&b.md"]}]}
    page = report_html.render(report)

    assert ("a", "href", "../src/app%20x.py") in attributes(page)
    assert ("a", "href", "../docs/a%26b.md") in attributes(page)
    assert ">src/app x.py:3</a>" in page
    assert ">docs/a&amp;b.md</a>" in page


@pytest.mark.parametrize("value", [
    "javascript:alert(1)", "data:text/html,x", "https://example.com/a.py:1", "../x.py:1", "a/../b.py:2", "/abs.py:4",
    "C:/x.py:1", "a\\b.py:1", "a\x00b.py:1", "a\nb.py:1", ".git/config:1", "./a.py:1", "a//b.py:1", "a.py:",
    "<path>:3", "a<b.py:1", "", None, 4.5, 7,
])
def test_unsafe_or_odd_locations_render_as_plain_text(value):
    page = report_html.render({"bugs": [{"id": "B-1", "summary": "s", "location": value}]})
    assert attributes(page) == []


def test_an_empty_report_renders_its_empty_states_and_no_crash():
    page = report_html.render({})

    assert page.startswith("<!doctype html>")
    assert "No confirmed bugs found." in page
    assert "No questions found." in page and "No requirements found." in page
    assert "before the analysis finished" not in page
    assert "Gaps (0)" in page
    assert "uncommitted changes included" not in page


def test_empty_sections_of_a_partial_report_do_not_read_as_a_clean_result():
    page = report_html.render({"status": "partial", "stop": "time limit reached"})

    assert "No confirmed bugs found before the analysis finished." in page
    assert "No questions found before the analysis finished." in page
    assert "No requirements found before the analysis finished." in page


def test_a_non_string_location_shows_the_no_location_fallback():
    page = report_html.render({"bugs": [{"id": "B-1", "summary": "s", "location": 4.5}]})

    assert "no verified location" in page
    assert "4.5" not in page


def test_money_that_cannot_be_a_float_shows_unknown():
    page = report_html.render({"cost": {"spent": 10**400, "cap": 2.0}})

    assert "Spent unknown of $2.00 cap" in page


def test_a_partial_report_shows_its_stop_reason_and_spend():
    report = {"status": "partial", "stop": "cost cap reached", "generated_at": "2026-12-02T00:00:00+00:00",
              "repo": {"name": "project", "head": "0123456789abcdef", "uncommitted": True},
              "cost": {"cap": 2.0, "spent": 2.5}, "verdict": {"summary": "1 confirmed bug"}}
    page = report_html.render(report)

    assert "Status: partial (cost cap reached)" in page
    assert "0123456 · uncommitted changes included" in page
    assert "Spent $2.50 of $2.00 cap" in page
    assert "1 confirmed bug" in page


def test_bugs_questions_and_grouped_requirements_render_in_order():
    report = {
        "bugs": [{"id": "B-1", "summary": "off by one", "requirement_id": "R-1", "location": "app.py:2"}],
        "questions": [{"id": "Q-0123456789", "question": "Is this intended? Users log in", "source": "agent",
                       "answer": "yes, email only"}],
        "requirements": [{"area": "functional", "origin": "intended", "statement": "logins work",
                          "citations": ["docs/vision.md"]},
                         {"area": "product", "origin": "uncertain", "statement": "ship it", "citations": []}],
        "gaps": [{"source": "answer", "summary": "answer to Q-0123456789 was not delivered"}],
    }
    page = report_html.render(report)

    assert page.index("<h2>Bugs</h2>") < page.index("<h2>Questions</h2>") < page.index("<h2>Requirements</h2>")
    assert "<h3>functional</h3>" in page and "<h3>product</h3>" in page
    assert '<span class="tag">uncertain</span> ship it' in page
    assert "Answer: yes, email only" in page
    assert "<pre>## Q-0123456789\n\n</pre>" in page
    assert page.count('<button type="button" data-copy>') == 1
    assert "<details><summary>Gaps (1)</summary>" in page
    assert "No confirmed bugs." not in page
    assert ("a", "href", "../app.py") in attributes(page)


def test_the_page_is_self_contained_with_csp_referrer_and_dark_mode():
    page = report_html.render({})

    assert '<meta name="referrer" content="no-referrer">' in page
    assert "@media (prefers-color-scheme: dark)" in page
    assert 'name="viewport"' in page
    assert not re.search(r"https?://", page)
    assert all(value.startswith("../") for _, _, value in attributes(page))


def test_the_csp_allows_only_the_hashes_of_the_emitted_style_and_script():
    page = report_html.render({})
    csp = re.search(r'Content-Security-Policy" content="([^"]*)"', page)
    assert csp is not None
    csp = csp.group(1)

    def source(text):
        return "'sha256-" + base64.b64encode(hashlib.sha256(text.encode()).digest()).decode() + "'"

    style, script = element(page, "style"), element(page, "script")
    assert f"style-src {source(style)}" in csp
    assert f"script-src {source(script)}" in csp
    assert "unsafe-inline" not in csp
    assert "base-uri 'none'" in csp and "form-action 'none'" in csp
    assert "default-src 'none'" in csp


def test_the_pasted_heading_round_trips_into_an_owner_answer(tmp_path):
    qid = "Q-0123456789"
    question = {"id": qid, "question": "Is this intended? Users log in", "source": "agent"}
    page = report_html.render({"questions": [question]})
    paste = html.unescape(element(page, "pre"))
    (tmp_path / ".mentat").mkdir()
    (tmp_path / ".mentat" / "intent.md").write_text(paste + "yes, email only.\n")

    answers, messages, gaps = local_report.owner_answers(tmp_path, {"questions": [question]})

    assert answers[qid][0] == "yes, email only."
    assert gaps == []


def test_no_network_url_appears_in_any_src_or_href_even_for_hostile_input():
    report = hostile_report()
    report["repo"]["name"] = "https://attacker.example/x"
    page = report_html.render(report)

    assert not [v for _, _, v in attributes(page) if re.match(r"\s*(https?|//)", v, re.IGNORECASE)]
    assert "https://attacker.example" in page  # shown as escaped text, never as a link


@pytest.mark.parametrize("report", [
    [], None, "x", 7,
    {"repo": [], "verdict": None, "cost": "x", "stop": ["a"], "status": {"x": 1}, "bugs": "x",
     "questions": [1, None, {"id": None, "question": ["q"], "answer": {"a": 1}}],
     "requirements": [{"citations": "x", "area": 3, "origin": None, "statement": [1]}, "junk"],
     "gaps": {"source": 1}},
    {"bugs": [{"location": 4.5, "summary": True, "requirement_id": [1]}], "cost": {"spent": True, "cap": None}},
    {"repo": {"head": 12345678, "uncommitted": "true"}, "cost": {"spent": float("nan"), "cap": 2}},
])
def test_wrong_types_do_not_crash(report):
    page = report_html.render(report)

    assert page.startswith("<!doctype html>") and page.endswith("</html>\n")
    assert not [v for _, _, v in attributes(page) if not v.startswith("../")]
    assert "uncommitted changes included" not in page


def test_the_copy_script_is_inline_and_reads_the_pre_next_to_its_button():
    page = report_html.render({"questions": [{"id": "Q-0123456789", "question": "q", "source": "agent"}]})

    assert "<script>" in page and "navigator.clipboard.writeText" in page
    assert "b.parentNode.querySelector('pre')" in page
    assert "<pre>## Q-0123456789" in page


def test_codex_report_shows_tokens_instead_of_spend_against_a_cap():
    report = {"backend": "codex", "status": "partial", "stop": "ChatGPT plan usage or rate limit reached",
              "generated_at": "2026-12-06T00:00:00+00:00", "repo": {"name": "project", "head": "0123456789abcdef"},
              "cost": {"cap": None, "tokens": 36840}, "verdict": {"summary": "0 confirmed bugs"}}
    page = report_html.render(report)

    assert '<p class="meta">Used 36840 tokens</p>' in page
    assert "Spent" not in page and "cap</p>" not in page
