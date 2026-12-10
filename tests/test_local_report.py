"""Local report rules, intent answers and the report write path. No network: every input is a fixture."""

import hashlib
import json
import os
import stat
import subprocess
import threading
import time
from pathlib import Path
from types import SimpleNamespace

import pytest

from mentat import autonomy_final_review, local_command, local_report, report_html
from mentat.autonomy_claude import MODEL as CLAUDE_MODEL
from mentat.autonomy_config import MODEL
from mentat.check_discovery import NO_CHECKS

ZERO_COST = {"cap": 2.0, "spent": 0.0, "calls": 0, "unmetered": 0, "cancelled": 0, "failed": 0, "in_flight": 0,
             "capped": False, "reason": None}
LAST = {"questions": [{"id": "Q-aaaaaaaaaa", "question": "Is this intended? Users log in"},
                      {"id": "Q-bbbbbbbbbb", "question": "Retries?"}]}
YES_DIGEST = hashlib.sha256(b"yes, email only.").hexdigest()


def git(repo, *args):
    return subprocess.run(["git", "-C", str(repo), *args], check=True, capture_output=True, text=True).stdout


def new_repo(path):
    path.mkdir(parents=True)
    git(path, "init", "-q")
    git(path, "config", "user.name", "Test")
    git(path, "config", "user.email", "test@example.com")
    return path


@pytest.fixture
def checkout(tmp_path):
    """A committed three-line file; its commit is the snapshot that locations are checked against."""
    repo = new_repo(tmp_path / "checkout")
    (repo / "app.py").write_text("a = 1\nb = 2\nc = 3\n")
    git(repo, "add", ".")
    git(repo, "commit", "-qm", "base")
    return repo, git(repo, "rev-parse", "HEAD").strip()


def domain(evidence, summary, location, requirement="R-1"):
    return {"kind": "domain_adjudicated", "payload": {"reviewer_id": "rev", "defect": {
        "id": f"d-{evidence}", "requirement_id": requirement, "evidence_id": evidence, "summary": summary,
        "location": location}}}


def adjudicated(evidence, summary):
    return {"kind": "defect_adjudicated", "payload": {"reviewer_id": "rev", "requirement_id": "R-1",
                                                      "evidence_id": evidence, "summary": summary}}


def build_for(checkout, *, events=(), projection=None, jobs=(), status="completed", **kwargs):
    raw = {"session": {"id": "s", "status": status}, "events": list(events), "jobs": list(jobs)}
    toplevel = checkout[0].parent / "project"
    return local_report.build(raw, {} if projection is None else projection, toplevel=toplevel, head="f" * 40,
                              uncommitted=False, checkout=checkout[0], snapshot=checkout[1],
                              stop=kwargs.pop("stop", None), cost=kwargs.pop("cost", ZERO_COST),
                              gaps=kwargs.pop("gaps", []), answers=kwargs.pop("answers", {}),
                              messages=kwargs.pop("messages", {}), hosts=(toplevel, checkout[0], Path.home()))


def digest(text):
    return hashlib.sha256(text.encode()).hexdigest()[:10]


def test_a_bug_needs_domain_adjudication_after_reproduction(checkout):
    events = [adjudicated("ev-1", "adj one"), adjudicated("ev-2", "adj only"), domain("ev-1", "Real bug", "app.py:2")]

    report = build_for(checkout, events=events)

    (bug,) = report["bugs"]
    assert (bug["summary"], bug["location"], bug["evidence_id"]) == ("Real bug", "app.py:2", "ev-1")
    assert report["verdict"]["confirmed_bugs"] == 1
    assert {"source": "unreproduced_bug", "summary": "suspected bug, not confirmed: adj only"} in report["gaps"]
    assert not any("adj one" in gap["summary"] for gap in report["gaps"])


def test_bug_ids_are_stable_over_case_spacing_and_line_and_merge_duplicates(checkout):
    events = [domain("ev-1", "Off by one", "app.py:2"), domain("ev-2", "  OFF   by one ", "app.py:3"),
              domain("ev-3", "Different", "app.py:1")]

    report = build_for(checkout, events=events)

    assert [bug["summary"] for bug in report["bugs"]] == ["Off by one", "Different"]
    assert report["bugs"][0]["id"] == "B-" + digest("app.py\noff by one")


def test_a_bug_without_a_verified_location_is_keyed_by_its_summary(checkout):
    report = build_for(checkout, events=[domain("ev-1", "Nowhere  Specific", "")])

    (bug,) = report["bugs"]
    assert bug["location"] is None and bug["id"] == "B-" + digest("nowhere specific")
    assert {"source": "unverified_location", "summary": f"bug location not verified: {bug['id']}"} in report["gaps"]


def test_a_tracked_symlink_is_not_a_bug_location(checkout):
    repo, commit = checkout
    os.symlink("app.py", repo / "link.py")
    git(repo, "add", "link.py")
    git(repo, "commit", "-qm", "link")
    link_commit = git(repo, "rev-parse", "HEAD").strip()

    report = build_for((repo, link_commit), events=[domain("ev-1", "Bug", "link.py:1")])

    (bug,) = report["bugs"]
    assert bug["location"] is None
    assert {"source": "unverified_location", "summary": f"bug location not verified: {bug['id']}"} in report["gaps"]


def test_a_valid_location_is_kept_and_its_bug_is_not_a_gap(checkout):
    report = build_for(checkout, events=[domain("ev-1", "Bug", "app.py:3")])

    assert report["bugs"][0]["location"] == "app.py:3"
    assert not [gap for gap in report["gaps"] if gap["source"] == "unverified_location"]


@pytest.mark.parametrize("location", [
    "app.py:4", "app.py:0", "missing.py:1", "../app.py:1", "/etc/hosts:1", "./app.py:1", "app.py", "app.py:x",
    "app.py:1 ", ".git/config:1", "app.py:9999999999", None,
])
def test_unverified_locations_become_gaps(checkout, location):
    report = build_for(checkout, events=[domain("ev-1", f"Bug at {location!r}", location)])

    (bug,) = report["bugs"]
    assert bug["location"] is None
    assert {"source": "unverified_location", "summary": f"bug location not verified: {bug['id']}"} in report["gaps"]


def test_host_paths_in_free_text_are_replaced_or_omitted(checkout):
    report = build_for(checkout, events=[domain("ev-1", "Seen in /Users/alice/proj/app.py too", "app.py:2")])

    assert report["bugs"][0]["summary"] == "Seen in <path> too"
    assert "/Users/alice" not in json.dumps(report)


def test_known_host_roots_with_spaces_are_replaced_whole(tmp_path, checkout):
    root = "/Volumes/Mac SSD/x"
    raw = {"session": {"id": "s", "status": "completed"},
           "events": [domain("ev-1", f"Seen at {root}/y.py", "app.py:2")], "jobs": []}

    report = local_report.build(raw, {}, toplevel=Path(root), head="f" * 40, uncommitted=False,
                                checkout=checkout[0], snapshot=checkout[1], stop=None, cost=ZERO_COST, gaps=[],
                                answers={}, messages={}, hosts=(Path(root),))

    text = json.dumps(report)
    assert report["bugs"][0]["summary"] == "Seen at <path>/y.py"
    assert "SSD" not in text and "Mac" not in text


def test_host_paths_in_summaries_never_reach_the_json(checkout):
    repo, _ = checkout
    report = build_for(checkout, events=[domain("ev-1", f"Seen in {repo}/app.py too", "app.py:2")])

    text = json.dumps(report)
    assert str(repo) not in text and str(repo.parent) not in text
    assert report["bugs"][0]["summary"] == "Seen in <path>/app.py too"


def test_key_tokens_in_events_are_omitted_and_the_rest_of_the_text_is_kept(checkout):
    key = "sk-" + "a" * 20
    report = build_for(checkout, events=[domain("ev-1", f"leaked {key} here", "app.py:2")])

    assert report["bugs"][0]["summary"] == "leaked <omitted> here"


def test_distinct_bugs_whose_text_has_home_or_risk_stay_distinct_and_readable(checkout):
    report = build_for(checkout, events=[domain("ev-1", "config in home/ is wrong", "app.py:1"),
                                         domain("ev-2", "risk-scoring is off", "app.py:2")])

    assert [bug["summary"] for bug in report["bugs"]] == ["config in home/ is wrong", "risk-scoring is off"]
    assert len({bug["id"] for bug in report["bugs"]}) == 2


def test_only_key_tokens_and_absolute_paths_are_scrubbed_from_text():
    key = "sk-" + "a" * 20
    assert local_report._text(f"{key} risk-scoring sk-short src/home/config.py pages/private/x", ()) == (
        "<omitted> risk-scoring sk-short src/home/config.py pages/private/x")
    assert local_report._text("see /etc/hosts and (/var/x)", ()) == "see <path> and (<path>)"


def test_questions_come_from_three_sources_with_stable_ids_and_no_duplicates(checkout):
    _, sha = checkout
    projection = {
        "requirements": [
            {"id": "R-1", "area": "functional", "statement": "Users log in with email", "origin": "uncertain",
             "citations": [{"path": "app.py", "revision": sha}]},
            {"id": "R-2", "area": "functional", "statement": "Totals are summed", "origin": "observed", "citations": []},
        ],
        "decisions": [
            {"id": "d1", "decision": "defer", "summary": "Should retries be capped?"},
            {"id": "d2", "decision": "defer", "summary": "Should retries be capped?"},
            {"id": "d3", "decision": "accept", "summary": "fine"},
        ],
    }
    jobs = [{"outcome": {"status": "succeeded", "result": {"findings": [
        {"id": "f1", "severity": "intent_question", "summary": "Is the cache per user?", "requirement_ids": ["R-2"]},
        {"id": "f2", "severity": "info", "summary": "not a question", "requirement_ids": []},
    ]}}}, {"outcome": None}]
    uncertain_id = "Q-" + digest("R-1\nis this intended? users log in with email")

    report = build_for(checkout, projection=projection, jobs=jobs, answers={uncertain_id: ("Yes, email only.", YES_DIGEST)})

    by_source = {question["source"]: question for question in report["questions"]}
    assert len(report["questions"]) == 3 and report["verdict"]["questions"] == 3
    assert by_source["uncertain_requirement"] == {
        "id": uncertain_id, "source": "uncertain_requirement", "question": "Is this intended? Users log in with email",
        "requirement_id": "R-1", "answer": None}
    assert by_source["deferral"]["requirement_id"] is None and by_source["deferral"]["answer"] is None
    assert by_source["deferral"]["id"] == "Q-" + digest("\nshould retries be capped?")
    assert by_source["agent"]["requirement_id"] == "R-2"
    assert by_source["agent"]["question"] == "Is the cache per user?"


def test_json_summaries_are_not_deferral_questions(checkout):
    projection = {"decisions": [
        {"id": "d1", "decision": "defer", "summary": '{"schema_version": 1, "findings": []}'},
        {"id": "d2", "decision": "defer", "summary": "Should retries be capped?"},
    ]}

    report = build_for(checkout, projection=projection)

    assert [question["question"] for question in report["questions"]] == ["Should retries be capped?"]


def test_a_structured_deferral_asks_its_findings(checkout):
    structured = json.dumps({"schema_version": 2, "findings": "Do five or three review rounds apply?"})
    projection = {"decisions": [{"decision": "defer", "summary": structured},
                                {"decision": "defer", "summary": json.dumps({"schema_version": 2, "findings": ["x"]})},
                                {"decision": "defer", "summary": json.dumps({"schema_version": 2})}]}

    report = build_for(checkout, projection=projection)

    assert [(q["source"], q["question"]) for q in report["questions"]] == [
        ("deferral", "Do five or three review rounds apply?")]


def test_a_host_path_in_a_structured_deferral_is_redacted(checkout):
    repo, _ = checkout
    structured = json.dumps({"schema_version": 2, "findings": f"Keep {repo}/app.py or {Path.home()}/notes.txt?"})

    report = build_for(checkout, projection={"decisions": [{"decision": "defer", "summary": structured}]})

    assert report["questions"][0]["question"] == "Keep <path>/app.py or <path>/notes.txt?"
    assert str(repo) not in json.dumps(report) and str(Path.home()) not in json.dumps(report)


def test_a_deferral_with_no_text_is_one_gap_however_many_are_withheld(checkout):
    projection = {"decisions": [{"decision": "defer"}, {"decision": "defer", "statement": 5, "summary": None}]}

    report = build_for(checkout, projection=projection)

    assert report["questions"] == []
    assert [gap for gap in report["gaps"] if gap["source"] == "deferral"] == [
        {"summary": "a reviewer deferral could not be shown", "source": "deferral"}]


def test_deeply_nested_deferral_text_is_asked_as_written(checkout):
    nested = "[" * 100_000 + "]" * 100_000 + " Keep the cache?"

    report = build_for(checkout, projection={"decisions": [{"decision": "defer", "summary": nested}]})

    assert [(q["source"], q["question"]) for q in report["questions"]] == [("deferral", nested)]


def test_a_key_after_an_underscore_or_hyphen_is_redacted():
    key = "sk-" + "a" * 20
    assert local_report._text(f"KEY_{key} x-{key} task-level disk{key}", ()) == (
        f"KEY_<omitted> x-<omitted> task-level disk{key}")


def test_every_open_ledger_finding_is_a_gap(checkout):
    unmapped = {"status": "gap", "summary": "Some tracked surfaces remain unmapped"}
    projection = {"findings": [
        unmapped, unmapped,
        {"status": "unsupported", "statement": "No checker covers this claim"},
        {"status": "awaiting-context", "summary": "Some requirements remain uncertain"},
        {"status": "revision-requested", "summary": "required context exceeds capacity"},
        {"status": "inconclusive", "summary": "review deferred"},
        {"status": "inconclusive", "summary": "Configured Audit checks did not pass", "origin": "controller"},
        {"status": "resolved", "summary": "not listed"},
        {"status": ["gap"], "summary": "not listed"},
    ]}
    note = "Agent note (written before checks ran): "
    blocking = [
        ("gap_finding", note + "Some tracked surfaces remain unmapped"),
        ("unsupported_finding", "No checker covers this claim"),
        ("inconclusive_finding", note + "review deferred"),
        ("inconclusive_finding", "Configured Audit checks did not pass"),  # the controller wrote it, so no agent note
    ]
    intermediate = [
        ("awaiting_context_finding", note + "Some requirements remain uncertain"),
        ("revision_requested_finding", note + "required context exceeds capacity"),
    ]

    def listed(status):
        report = build_for(checkout, projection=projection, status=status)
        assert report["verdict"]["gaps"] == len(report["gaps"])
        return sorted((gap["source"], gap["summary"]) for gap in report["gaps"])

    assert listed("blocked") == sorted(blocking + intermediate)
    # a completed session left nothing open, so its intermediate findings are stale
    assert listed("completed") == sorted(blocking)
    assert autonomy_final_review.GAP_FINDING_STATUSES == local_report._BLOCKING_FINDINGS


def test_gaps_name_their_sources_and_repeat_once(checkout):
    events = [{"kind": "formal_gaps", "payload": {"reason": "claims remain unresolved", "claim_ids": ["c"]}}] * 2
    projection = {"findings": [{"id": "f", "status": "inconclusive", "summary": "Not reproduced by a trusted worker"}]}
    gaps = [("snapshot", "file over 5 MB not sent: big.bin"), ("check_discovery", NO_CHECKS)]

    report = build_for(checkout, events=events, projection=projection, gaps=gaps,
                       cost={**ZERO_COST, "unmetered": 1, "cancelled": 2, "failed": 1, "calls": 3})

    sources = [(gap["source"], gap["summary"]) for gap in report["gaps"]]
    assert sources == [
        ("snapshot", "file over 5 MB not sent: big.bin"),
        ("check_discovery", NO_CHECKS),
        ("formal_gaps", "formal gap: claims remain unresolved"),
        ("inconclusive_finding", "Agent note (written before checks ran): Not reproduced by a trusted worker"),
        ("spend", "1 model call could not be metered; spend may be understated"),
        ("spend", "2 in-flight model calls cut short; their spend may not be counted"),
        ("model_calls", "1 of 3 model calls failed"),
    ]
    assert report["verdict"]["gaps"] == len(sources)


def test_failed_calls_make_the_report_partial_even_when_the_session_completed(checkout):
    report = build_for(checkout, cost={**ZERO_COST, "failed": 1, "calls": 2})

    assert (report["status"], report["stop"]) == ("partial", None)


def test_status_is_complete_only_for_a_finished_uncapped_session(checkout):
    assert build_for(checkout)["status"] == "complete"
    assert build_for(checkout, status="blocked")["status"] == "complete"
    assert build_for(checkout, status="running")["status"] == "partial"
    assert build_for(checkout, stop="cost cap reached")["stop"] == "cost cap reached"
    assert build_for(checkout, stop="cost cap reached")["status"] == "partial"


def test_missing_session_or_projection_is_a_partial_report_with_its_reason(checkout):
    _, sha = checkout
    common = {"toplevel": checkout[0], "head": "f" * 40, "uncommitted": True, "checkout": checkout[0],
              "snapshot": sha, "stop": None, "cost": ZERO_COST, "gaps": [], "answers": {}, "messages": {},
              "hosts": ()}
    without_session = local_report.build(None, None, **common)
    without_projection = local_report.build({"session": {"id": "s", "status": "completed"}, "events": [], "jobs": []},
                                            None, **common)

    assert (without_session["status"], without_session["stop"]) == ("partial", "session did not start")
    assert (without_projection["status"], without_projection["stop"]) == ("partial", "projection unavailable")
    assert without_session["repo"] == {"name": "checkout", "head": "f" * 40, "snapshot": sha, "uncommitted": True}
    assert without_session["verdict"]["summary"] == "0 confirmed bugs, 0 questions, 0 gaps"


def test_an_answer_counts_as_delivered_only_when_this_runs_session_consumed_it(checkout):
    projection = {"requirements": [{"id": "R-1", "area": "functional", "statement": "Users log in",
                                    "origin": "uncertain", "citations": []}]}
    qid = "Q-" + digest("R-1\nis this intended? users log in")
    message = local_report._message(qid, "Is this intended? Users log in", "Yes, email only.",
                                    "from the repository's .mentat/intent.md")
    answers = {qid: ("Yes, email only.", YES_DIGEST)}
    events = [{"seq": 2, "kind": "human_feedback", "payload": {"message": message}}]

    consumed = build_for(checkout, projection=projection, answers=answers, messages={qid: message},
                         events=[*events, {"seq": 3, "kind": "feedback_consumed", "payload": {"seq": 2}}])
    undelivered = build_for(checkout, projection=projection, answers=answers, messages={qid: message},
                            events=events)

    assert consumed["answers_sent"] == [{"id": qid, "digest": YES_DIGEST}]
    assert consumed["questions"][0]["answer"] == "Yes, email only."
    assert undelivered["answers_sent"] == []
    assert undelivered["questions"][0]["answer"] is None
    assert {"source": "answer", "summary": f"answer to {qid} was not delivered; it will be sent next run"} in undelivered["gaps"]


def test_previous_report_must_have_a_known_shape(tmp_path):
    cache = tmp_path / "cache"
    cache.mkdir()
    assert local_report.previous(cache) == (None, [])
    (cache / "last-report.json").write_text(json.dumps({"questions": {}}))
    assert local_report.previous(cache) == (None, [("previous", "previous report unreadable")])
    (cache / "last-report.json").write_text(json.dumps({"questions": []}))
    assert local_report.previous(cache) == ({"questions": []}, [])


def write_intent(project, text):
    (project / ".mentat").mkdir(exist_ok=True)
    (project / ".mentat" / "intent.md").write_text(text)


def test_intent_answers_are_parsed_and_unknown_ids_are_gaps(tmp_path):
    project = new_repo(tmp_path / "project")
    write_intent(project, "# Intent\n\n## Q-aaaaaaaaaa\nYes, email only.\n\n## Q-bbbbbbbbbb\n\n## Notes\nnot an answer\n\n"
                          "## Q-cccccccccc\nOrphan answer\n")

    answers, messages, gaps = local_report.owner_answers(project, LAST)

    assert answers == {"Q-aaaaaaaaaa": ("Yes, email only.", YES_DIGEST)}
    message = messages["Q-aaaaaaaaaa"]
    assert "to the question Q-aaaaaaaaaa " in message and json.dumps("Is this intended? Users log in") in message and json.dumps("Yes, email only.") in message
    assert "repository's .mentat/intent.md" in message and 'origin "intended"' in message
    assert len(message) <= local_report.MESSAGE_LIMIT
    assert gaps == [("unknown_answer", "answer to unknown question Q-cccccccccc")]


def test_any_atx_heading_ends_an_answer_and_only_q_headings_start_one(tmp_path):
    project = new_repo(tmp_path / "project")
    write_intent(project, "## Q-aaaaaaaaaa\nYes, email only.\n# Title\nnot part of it\n### Sub\nalso not\n"
                          "## Q-bbbbbbbbbb\nBody\n### Q-cccccccccc\nnot an answer\n")

    answers, _, gaps = local_report.owner_answers(project, {"questions": LAST["questions"] + [
        {"id": "Q-cccccccccc", "question": "Third?"}]})

    assert answers == {"Q-aaaaaaaaaa": ("Yes, email only.", YES_DIGEST),
                       "Q-bbbbbbbbbb": ("Body", hashlib.sha256(b"body").hexdigest())}
    assert gaps == [("intent", "answer to Q-aaaaaaaaaa was cut at a heading"),
                    ("intent", "answer to Q-bbbbbbbbbb was cut at a heading")]


@pytest.mark.parametrize("fence", ["```", "~~~"])
def test_headings_inside_a_fenced_block_do_not_end_an_answer(tmp_path, fence):
    project = new_repo(tmp_path / "project")
    write_intent(project, f"## Q-aaaaaaaaaa\nSee:\n{fence}\n## Q-bbbbbbbbbb\n# not a heading\n{fence}\nDone.\n")

    answers, _, gaps = local_report.owner_answers(project, LAST)

    assert answers["Q-aaaaaaaaaa"][0] == f"See:\n{fence}\n## Q-bbbbbbbbbb\n# not a heading\n{fence}\nDone."
    assert "Q-bbbbbbbbbb" not in answers and gaps == []


def test_up_to_three_leading_spaces_make_a_heading_and_a_bare_hash_ends_an_answer(tmp_path):
    project = new_repo(tmp_path / "project")
    write_intent(project, "   ## Q-aaaaaaaaaa\nYes, email only.\n##\nlost\n    ## Q-bbbbbbbbbb\nIndented text\n")

    answers, _, gaps = local_report.owner_answers(project, LAST)

    assert answers == {"Q-aaaaaaaaaa": ("Yes, email only.", YES_DIGEST)}
    assert gaps == [("intent", "answer to Q-aaaaaaaaaa was cut at a heading")]


def test_a_heading_after_an_answer_is_a_cut_only_when_text_follows_it(tmp_path):
    project = new_repo(tmp_path / "project")
    write_intent(project, "## Q-aaaaaaaaaa\nYes, email only.\n### Notes\n")

    answers, _, gaps = local_report.owner_answers(project, LAST)

    assert answers == {"Q-aaaaaaaaaa": ("Yes, email only.", YES_DIGEST)} and gaps == []


def test_answer_ids_match_case_insensitively_and_a_bom_is_ignored(tmp_path):
    project = new_repo(tmp_path / "project")
    write_intent(project, "﻿## q-AAAAAAAAAA\nYes, email only.\n")

    answers, _, _ = local_report.owner_answers(project, LAST)

    assert list(answers) == ["Q-aaaaaaaaaa"]


def test_duplicate_answers_keep_the_last_non_empty_body(tmp_path):
    project = new_repo(tmp_path / "project")
    write_intent(project, "## Q-aaaaaaaaaa\nfirst\n## Q-aaaaaaaaaa\nsecond\n## Q-aaaaaaaaaa\n\n")

    answers, messages, _ = local_report.owner_answers(project, LAST)

    assert answers["Q-aaaaaaaaaa"][0] == "second" and "second" in messages["Q-aaaaaaaaaa"]


def test_a_journal_answer_names_its_origin_and_keeps_its_question_id():
    entries = [{"questionId": "Q-aaaaaaaaaa", "question": "Is this intended? Users log in", "answer": "Yes, email only.",
                "auditId": "a" * 32, "entryDigest": "b" * 64}]

    answers, messages, gaps = local_report.journal_answers(entries)

    assert answers == {"Q-aaaaaaaaaa": ("Yes, email only.", YES_DIGEST)}
    message = messages["Q-aaaaaaaaaa"]
    assert "to the question Q-aaaaaaaaaa " in message and "from Mentat's decision journal" in message
    assert "intent.md" not in message
    assert gaps == []


def test_a_journal_answer_too_long_to_send_is_a_gap():
    entries = [{"questionId": "Q-aaaaaaaaaa", "question": "q" * local_report.MESSAGE_LIMIT, "answer": "Yes",
                "auditId": "a" * 32, "entryDigest": "b" * 64}]

    answers, messages, gaps = local_report.journal_answers(entries)

    assert answers == {} and messages == {}
    assert gaps == [("answer", f"answer to Q-aaaaaaaaaa is too long to send (limit {local_report.MESSAGE_LIMIT} characters)")]


def test_unknown_ids_are_capped_in_their_gap(tmp_path):
    project = new_repo(tmp_path / "project")
    write_intent(project, "## Q-" + "a" * 100 + "\nYes\n")

    _, _, gaps = local_report.owner_answers(project, LAST)

    assert gaps == [("unknown_answer", "answer to unknown question Q-" + "a" * 62)]


def test_symlinked_intent_file_is_refused(tmp_path):
    project = new_repo(tmp_path / "project")
    (project / ".mentat").mkdir()
    outside = tmp_path / "outside.md"
    outside.write_text("## Q-aaaaaaaaaa\nYes\n")
    (project / ".mentat" / "intent.md").symlink_to(outside)

    assert local_report.owner_answers(project, LAST) == ({}, {}, [("intent", "intent.md not read: symbolic link")])


def test_symlinked_mentat_directory_is_not_read(tmp_path):
    project = new_repo(tmp_path / "project")
    outside = tmp_path / "outside"
    outside.mkdir()
    (outside / "intent.md").write_text("## Q-aaaaaaaaaa\nYes\n")
    (project / ".mentat").symlink_to(outside)

    assert local_report.owner_answers(project, LAST) == (
        {}, {}, [("intent", "intent.md not read: .mentat is not a real directory")])


def test_intent_file_over_the_size_cap_is_not_read(tmp_path):
    project = new_repo(tmp_path / "project")
    write_intent(project, "## Q-aaaaaaaaaa\n" + "x" * local_report.INTENT_LIMIT)

    assert local_report.owner_answers(project, LAST) == ({}, {}, [("intent", "intent.md not read: over 64 KiB")])


def test_answer_too_long_for_feedback_is_not_sent(tmp_path):
    project = new_repo(tmp_path / "project")
    write_intent(project, "## Q-aaaaaaaaaa\n" + "y" * 9000 + "\n")

    answers, messages, gaps = local_report.owner_answers(project, LAST)

    assert (answers, messages) == ({}, {})
    assert gaps == [("intent", f"answer to Q-aaaaaaaaaa is too long to send (limit {local_report.MESSAGE_LIMIT} characters)")]


def test_non_latin_question_and_answer_are_measured_by_their_characters(tmp_path):
    project = new_repo(tmp_path / "project")
    write_intent(project, "## Q-aaaaaaaaaa\n" + "是" * 1500 + "\n")

    answers, messages, gaps = local_report.owner_answers(project, {"questions": [{"id": "Q-aaaaaaaaaa", "question": "界" * 1500}]})

    assert "Q-aaaaaaaaaa" in answers and gaps == []
    assert "是" * 1500 in messages["Q-aaaaaaaaaa"]


def test_missing_intent_file_has_no_answers_and_no_gap(tmp_path):
    project = new_repo(tmp_path / "project")

    assert local_report.owner_answers(project, LAST) == ({}, {}, [])


def test_owner_answers_are_sent_through_control_once_the_session_exists():
    coordinator = SimpleNamespace(session_id=None, calls=[])
    coordinator.control = lambda action, payload: coordinator.calls.append((action, payload))
    done = threading.Event()

    thread = local_command._deliver(coordinator, {"Q-a": "first", "Q-b": "second"}, done)
    time.sleep(0.1)
    assert coordinator.calls == []
    coordinator.session_id = "session"
    thread.join(5)

    assert not thread.is_alive()
    assert coordinator.calls == [("feedback", {"message": "first"}), ("feedback", {"message": "second"})]


def test_owner_answers_are_not_sent_when_the_run_ends_before_a_session():
    coordinator = SimpleNamespace(session_id=None, calls=[])
    coordinator.control = lambda action, payload: coordinator.calls.append((action, payload))
    done = threading.Event()

    thread = local_command._deliver(coordinator, {"Q-a": "first"}, done)
    done.set()
    thread.join(5)

    assert not thread.is_alive() and coordinator.calls == []


def test_sending_stops_when_the_run_is_done(tmp_path):
    coordinator = SimpleNamespace(session_id="session", calls=[])
    coordinator.control = lambda action, payload: coordinator.calls.append((action, payload))
    done = threading.Event()
    done.set()

    local_command._deliver(coordinator, {"Q-a": "first"}, done).join(5)

    assert coordinator.calls == []


def test_report_is_written_private_excluded_once_and_checked_by_git(checkout, tmp_path):
    repo, _ = checkout
    cache = tmp_path / "state" / "local" / "hash"
    run = cache / "runs" / "request"
    run.mkdir(parents=True)
    cache.mkdir(parents=True, exist_ok=True)
    report = build_for(checkout)

    local_report.write(report, toplevel=repo, cache=cache, run=run)
    local_report.write(report, toplevel=repo, cache=cache, run=run)

    exclude = (repo / ".git" / "info" / "exclude").read_text().splitlines()
    assert exclude.count(".mentat/report.json") == 1 and exclude.count(".mentat/report.html") == 1
    assert json.loads((repo / ".mentat" / "report.json").read_text())["schema_version"] == 1
    assert git(repo, "check-ignore", ".mentat/.report.json.abc123").strip() == ".mentat/.report.json.abc123"
    assert git(repo, "check-ignore", ".mentat/.report.html.abc123").strip() == ".mentat/.report.html.abc123"
    assert stat.S_IMODE((cache / "last-report.json").stat().st_mode) == 0o600
    assert stat.S_IMODE((run / "report.json").stat().st_mode) == 0o600
    assert git(repo, "status", "--porcelain") == ""
    assert local_report.previous(cache)[0]["status"] == report["status"]


def test_exclude_lines_are_added_once_from_a_linked_worktree(checkout, tmp_path):
    repo, _ = checkout
    git(repo, "worktree", "add", "-q", str(tmp_path / "linked"))
    cache = tmp_path / "state"
    cache.mkdir()
    (cache / "run").mkdir()

    local_report.write(build_for(checkout), toplevel=tmp_path / "linked", cache=cache, run=cache / "run")
    local_report.write(build_for(checkout), toplevel=repo, cache=cache, run=cache / "run")

    exclude = (repo / ".git" / "info" / "exclude").read_text().splitlines()
    assert exclude.count(".mentat/report.json") == 1 and exclude.count(".mentat/report.html") == 1
    assert (tmp_path / "linked" / ".mentat" / "report.json").is_file()


def test_symlinked_mentat_directory_is_refused_and_the_target_is_untouched(checkout, tmp_path):
    repo, _ = checkout
    outside = tmp_path / "outside"
    outside.mkdir()
    (repo / ".mentat").symlink_to(outside)
    cache = tmp_path / "state"
    cache.mkdir()
    (cache / "run").mkdir()

    with pytest.raises(ValueError, match="real directory"):
        local_report.write(build_for(checkout), toplevel=repo, cache=cache, run=cache / "run")

    assert list(outside.iterdir()) == []


def test_symlinked_report_is_refused_and_the_target_is_untouched(checkout, tmp_path):
    repo, _ = checkout
    (repo / ".mentat").mkdir()
    outside = tmp_path / "outside.json"
    outside.write_text("keep")
    (repo / ".mentat" / "report.json").symlink_to(outside)
    cache = tmp_path / "state"
    cache.mkdir()
    (cache / "run").mkdir()

    with pytest.raises(ValueError, match="symbolic link"):
        local_report.write(build_for(checkout), toplevel=repo, cache=cache, run=cache / "run")

    assert outside.read_text() == "keep"


def test_report_html_is_rendered_from_the_json_beside_it(checkout, tmp_path):
    repo, _ = checkout
    cache = tmp_path / "state"
    cache.mkdir()
    (cache / "run").mkdir()

    local_report.write(build_for(checkout), toplevel=repo, cache=cache, run=cache / "run")

    page = repo / ".mentat" / "report.html"
    rendered = json.loads((repo / ".mentat" / "report.json").read_text())
    assert page.read_text(encoding="utf-8") == report_html.render(rendered)
    assert stat.S_IMODE(page.stat().st_mode) == 0o644
    assert git(repo, "status", "--porcelain") == ""


def test_symlinked_html_report_is_refused_before_anything_is_written(checkout, tmp_path):
    repo, _ = checkout
    (repo / ".mentat").mkdir()
    outside = tmp_path / "outside.html"
    outside.write_text("keep")
    (repo / ".mentat" / "report.html").symlink_to(outside)
    cache = tmp_path / "state"
    cache.mkdir()
    (cache / "run").mkdir()

    with pytest.raises(ValueError, match="report.html must not be a symbolic link"):
        local_report.write(build_for(checkout), toplevel=repo, cache=cache, run=cache / "run")

    assert outside.read_text() == "keep"
    assert not (repo / ".mentat" / "report.json").exists()
    assert not (cache / "last-report.json").exists()
    assert list((cache / "run").iterdir()) == []


def test_a_rendering_failure_keeps_the_json_and_removes_the_stale_page(checkout, tmp_path, monkeypatch):
    repo, _ = checkout
    cache = tmp_path / "state"
    cache.mkdir()
    (cache / "run").mkdir()
    (repo / ".mentat").mkdir()
    (repo / ".mentat" / "report.html").write_text("old page")

    def broken(report):
        raise KeyError("/Users/example/secret")

    monkeypatch.setattr(report_html, "render", broken)
    with pytest.raises(local_report.PageError, match="^KeyError$"):
        local_report.write(build_for(checkout), toplevel=repo, cache=cache, run=cache / "run")

    assert json.loads((repo / ".mentat" / "report.json").read_text())["schema_version"] == 1
    assert not (repo / ".mentat" / "report.html").exists()


def test_failed_start_keeps_recognized_intent_and_questions_from_an_intervening_report(checkout, tmp_path):
    repo, sha = checkout
    cache, run = tmp_path / "cache", tmp_path / "run"
    cache.mkdir()
    run.mkdir()
    prior = {"id": "Q-aaaaaaaaaa", "question": "Require email login?"}
    newer = {"id": "Q-bbbbbbbbbb", "question": "Require two-factor authentication?"}
    write_intent(repo, "## Q-aaaaaaaaaa\nUse email only.\n")
    answers, messages, _ = local_report.owner_answers(repo, {"questions": [prior]})
    assert prior["id"] in answers
    # An overlapping session writes a new question after this run reads its answer.
    (cache / "last-report.json").write_text(json.dumps({"questions": [newer]}))
    report = local_report.build(None, None, toplevel=repo, head=sha, uncommitted=False, checkout=repo,
                                snapshot=sha, stop=None, cost=ZERO_COST, gaps=[], answers=answers,
                                messages=messages, hosts=())
    local_report.write(report, toplevel=repo, cache=cache, run=run, keep_questions=True,
                       retained_questions=[prior])

    saved, _ = local_report.previous(cache)
    assert saved["questions"] == [newer, prior]
    _, next_messages, gaps = local_report.owner_answers(repo, saved)
    assert prior["id"] in next_messages and not gaps
    public = json.loads((repo / ".mentat/report.json").read_text())
    assert public["questions"] == [] and public["answers_sent"] == []


def test_last_report_advances_only_after_the_repository_report_is_written(checkout, tmp_path, monkeypatch):
    repo, _ = checkout
    cache = tmp_path / "state"
    cache.mkdir()
    (cache / "run").mkdir()
    local_report.write(build_for(checkout), toplevel=repo, cache=cache, run=cache / "run")
    kept = (cache / "last-report.json").read_bytes()
    real_atomic = local_report._atomic

    def denied(path, text, mode):
        if path == repo / ".mentat" / "report.json":
            raise PermissionError(13, "Permission denied")
        real_atomic(path, text, mode)

    monkeypatch.setattr(local_report, "_atomic", denied)
    with pytest.raises(PermissionError):
        local_report.write(build_for(checkout, status="partial"), toplevel=repo, cache=cache, run=cache / "run")

    assert (cache / "last-report.json").read_bytes() == kept


def test_a_page_that_cannot_be_encoded_keeps_the_json_and_leaves_no_temporary_file(checkout, tmp_path):
    repo, _ = checkout
    cache = tmp_path / "state"
    cache.mkdir()
    (cache / "run").mkdir()
    report = build_for(checkout)
    report["verdict"]["summary"] = "lone \ud800 surrogate"

    with pytest.raises(local_report.PageError, match="^UnicodeEncodeError$"):
        local_report.write(report, toplevel=repo, cache=cache, run=cache / "run")

    assert json.loads((repo / ".mentat" / "report.json").read_text())["schema_version"] == 1
    assert not (repo / ".mentat" / "report.html").exists()
    assert list((repo / ".mentat").glob(".report.html.*")) == []


def test_symlinked_git_info_directory_is_refused(checkout, tmp_path):
    repo, _ = checkout
    outside = tmp_path / "outside"
    outside.mkdir()
    info = repo / ".git" / "info"
    for child in info.iterdir():
        child.unlink()
    info.rmdir()
    info.symlink_to(outside)
    cache = tmp_path / "state"
    cache.mkdir()
    (cache / "run").mkdir()

    with pytest.raises(ValueError, match="symbolic links"):
        local_report.write(build_for(checkout), toplevel=repo, cache=cache, run=cache / "run")

    assert list(outside.iterdir()) == []


def test_symlinked_exclude_file_is_refused(checkout, tmp_path):
    repo, _ = checkout
    outside = tmp_path / "outside-exclude"
    outside.write_text("keep\n")
    exclude = repo / ".git" / "info" / "exclude"
    exclude.unlink(missing_ok=True)
    exclude.symlink_to(outside)
    cache = tmp_path / "state"
    cache.mkdir()
    (cache / "run").mkdir()

    with pytest.raises(ValueError, match="symbolic links"):
        local_report.write(build_for(checkout), toplevel=repo, cache=cache, run=cache / "run")

    assert outside.read_text() == "keep\n"


def test_git_failures_show_a_fixed_message_without_stderr(tmp_path):
    with pytest.raises(ValueError, match="^git rev-parse failed$"):
        local_command._git(tmp_path, "rev-parse", "--verify", "no-such-ref", env={"PATH": "/usr/bin:/bin"})


def test_tilde_home_paths_are_scrubbed():
    assert local_report._text("see ~alice/x.py and ~/notes", ()) == "see <path> and <path>"


@pytest.mark.parametrize("prefix", ["", " ", "'", '"', "`", "(", "[", "<", "=", ":", ","])
def test_an_absolute_path_is_scrubbed_after_each_start_boundary(prefix):
    assert local_report._text(f"{prefix}/etc/hosts x", ()) == f"{prefix}<path> x"


@pytest.mark.parametrize("url", ["http://host/x", "https://example.com/a/b", "see https://example.com/a/b here"])
def test_urls_keep_their_scheme_and_path(url):
    assert local_report._text(url, ()) == url


def test_a_path_with_a_space_in_an_unknown_root_is_one_placeholder():
    assert local_report._text("saw /Volumes/Mac SSD/other/app.py here", ()) == "saw <path> here"


def test_a_cut_at_a_heading_is_only_a_gap_when_text_precedes_the_next_question(tmp_path):
    project = new_repo(tmp_path / "project")
    write_intent(project, "## Q-aaaaaaaaaa\nYes\n### Notes\n## Q-bbbbbbbbbb\nBody\n")

    answers, _, gaps = local_report.owner_answers(project, LAST)

    assert answers["Q-aaaaaaaaaa"][0] == "Yes" and gaps == []


def test_closing_hashes_are_not_part_of_a_heading(tmp_path):
    project = new_repo(tmp_path / "project")
    write_intent(project, "## Q-aaaaaaaaaa ##\nYes, email only.\n")

    answers, _, _ = local_report.owner_answers(project, LAST)

    assert list(answers) == ["Q-aaaaaaaaaa"]


def test_intent_is_split_on_newlines_and_a_carriage_return_is_not_text(tmp_path):
    project = new_repo(tmp_path / "project")
    write_intent(project, "## Q-aaaaaaaaaa\r\nYes, email only.\r\n## Q-bbbbbbbbbb\r\nBody\r\n")

    answers, _, _ = local_report.owner_answers(project, LAST)

    assert answers["Q-aaaaaaaaaa"][0] == "Yes, email only." and answers["Q-bbbbbbbbbb"][0] == "Body"


def test_an_unclosed_fence_is_a_gap_when_a_later_question_was_read_as_its_text(tmp_path):
    project = new_repo(tmp_path / "project")
    write_intent(project, "## Q-aaaaaaaaaa\nYes, email only.\n```\n## Q-bbbbbbbbbb\nBody\n")

    answers, _, gaps = local_report.owner_answers(project, LAST)

    assert gaps == [("intent", "intent.md has an unclosed code fence; later answers were read as text")]
    assert "Q-bbbbbbbbbb" not in answers


def test_an_intent_fifo_is_refused_without_waiting_for_a_writer(tmp_path):
    project = new_repo(tmp_path / "project")
    (project / ".mentat").mkdir()
    os.mkfifo(project / ".mentat" / "intent.md")

    assert local_report.owner_answers(project, LAST) == ({}, {}, [("intent", "intent.md not read: not a regular file")])


def test_identical_answers_under_different_ids_get_messages_that_name_their_own_id(tmp_path):
    project = new_repo(tmp_path / "project")
    write_intent(project, "## Q-aaaaaaaaaa\nSame.\n## Q-bbbbbbbbbb\nSame.\n")

    _, messages, _ = local_report.owner_answers(project, LAST)

    assert messages["Q-aaaaaaaaaa"] != messages["Q-bbbbbbbbbb"]
    assert "Q-bbbbbbbbbb" not in messages["Q-aaaaaaaaaa"] and "Q-aaaaaaaaaa" in messages["Q-aaaaaaaaaa"]


def test_report_names_its_backend_and_model_on_both_backends(checkout):
    assert build_for(checkout)["backend"] == "claude"
    assert build_for(checkout)["model"] == CLAUDE_MODEL
    codex = local_report.build(None, None, toplevel=checkout[0], head="f" * 40, uncommitted=False,
                               checkout=checkout[0], snapshot=checkout[1], stop=None,
                               cost={"cap": None, "tokens": 0, "calls": 0, "unmetered": 0, "cancelled": 0,
                                     "failed": 0, "in_flight": 0, "capped": False, "reason": None},
                               gaps=[], answers={}, messages={}, hosts=(), backend="codex", model=MODEL)
    assert (codex["backend"], codex["model"], codex["cost"]["cap"]) == ("codex", MODEL, None)
