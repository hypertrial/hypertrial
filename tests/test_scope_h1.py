import json
import uuid

import pytest
from test_scope import (
    CONTRACT,
    GIVEN_ID,
    NOTES,
    PLAN,
    RULES,
    SUMMARY,
    builds,  # noqa: F401 - the fake image build the S1 tests use
    git,
    make_workspace,
    manifest,
    tree_digest,
)

from mentat import scope, workspace
from mentat.autonomy_spec_scope import validate_specification

pytestmark = pytest.mark.usefixtures("builds")

DUPLICATED = CONTRACT + f"| XCHG-004 | {RULES['XCHG-001']} |\n"
NONFUNCTIONAL = "Each order is acknowledged within 50 milliseconds at the 99th percentile."


def form(**changes) -> dict:
    return {"summary": SUMMARY, "plan": PLAN, "manifest": manifest(), "requirements": [], **changes}


def owner(**changes) -> dict:
    return {"area": "nonfunctional", "statement": NONFUNCTIONAL, "origin": "intended", **changes}


def draft_record(wid: str, operation: str, revision: str, normalised: dict) -> dict:
    return {
        "version": 1,
        "operationId": operation,
        "workspaceId": wid,
        "createdAt": "2026-12-07T08:55:00+00:00",
        "revision": revision,
        "status": "valid",
        "form": normalised,
        "errors": [],
        "agent": {"backend": "codex", "model": "test", "tokens": 1, "seconds": 1},
    }


def test_requirements_seed_after_obligations_and_before_placeholders(tmp_path):
    state, wid, copy = make_workspace(tmp_path)
    requirement = owner(id="11111111-1111-4111-8111-111111111111")

    result = scope.save(state, wid, form(requirements=[requirement]))

    assert result["status"] == "saved" and result["fas"] == {"records": 7, "areas": 6}
    records = json.loads(git(copy, "show", "HEAD:.mentat/fas.json"))["requirements"]
    assert [record["id"] for record in records[:3]] == [
        GIVEN_ID,
        str(uuid.uuid5(uuid.UUID(wid), "XCHG-002")),
        "11111111-1111-4111-8111-111111111111",
    ]
    assert records[2] == {
        "id": "11111111-1111-4111-8111-111111111111",
        "area": "nonfunctional",
        "statement": NONFUNCTIONAL,
        "origin": "intended",
        "spec_path": NOTES,
        "status": "unattempted",
        "citations": [],
    }
    assert {r["area"] for r in records[3:]} == {"product", "architecture", "data-api", "acceptance"}
    assert validate_specification(copy)["requirements"] == records


def test_missing_requirement_id_is_uuid5_of_the_statement(tmp_path):
    state, wid, _ = make_workspace(tmp_path)
    requirement = owner()

    normalised, errors = scope.validate_form(state, wid, form(requirements=[requirement]))

    expected = str(uuid.uuid5(uuid.UUID(wid), "requirement:" + NONFUNCTIONAL))
    assert errors == []
    assert normalised["requirements"] == [{**requirement, "id": expected}]


def test_source_citation_is_the_verbatim_line_at_source_head(tmp_path):
    state, wid, copy = make_workspace(tmp_path)
    source_head = workspace.get(state, wid)["sourceHead"]
    statement = RULES["XCHG-003"]
    requirement = owner(area="functional", statement=statement, source="docs/contract.md")

    result = scope.save(state, wid, form(requirements=[requirement]))

    assert result["status"] == "saved"
    rid = str(uuid.uuid5(uuid.UUID(wid), "requirement:" + statement))
    records = json.loads(git(copy, "show", "HEAD:.mentat/fas.json"))["requirements"]
    record = next(r for r in records if r["id"] == rid)
    blob = git(copy, "rev-parse", f"{source_head}:docs/contract.md")
    assert record["citations"] == [
        {"path": "docs/contract.md", "revision": source_head, "source": f"lines 7-7, blob {blob}"}
    ]


@pytest.mark.parametrize(
    ("contract", "requirement", "reason"),
    [
        pytest.param(CONTRACT, {"area": "bogus"}, "area", id="bad-area"),
        pytest.param(CONTRACT, {"origin": "guessed"}, "origin", id="bad-origin"),
        pytest.param(CONTRACT, {"id": GIVEN_ID}, "obligation", id="id-of-an-obligation"),
        pytest.param(CONTRACT, {"source": "docs/missing.md"}, "tracked", id="untracked-source"),
        pytest.param(
            CONTRACT,
            {"source": "docs/contract.md", "statement": "Amendments keep the order ID."},
            "occurs 0",
            id="not-verbatim",
        ),
        pytest.param(
            DUPLICATED,
            {"source": "docs/contract.md", "statement": RULES["XCHG-001"]},
            "occurs 2",
            id="found-twice",
        ),
    ],
)
def test_requirement_errors_are_invalid_and_write_nothing(tmp_path, contract, requirement, reason):
    state, wid, copy = make_workspace(tmp_path, contract)
    before = (git(copy, "rev-parse", "HEAD"), tree_digest(state), tree_digest(copy))

    result = scope.save(
        state, wid, form(requirements=[{**owner(area="functional"), **requirement}])
    )

    assert result["status"] == "invalid"
    assert any(reason in error for error in result["errors"]), result["errors"]
    assert (git(copy, "rev-parse", "HEAD"), tree_digest(state), tree_digest(copy)) == before


def test_duplicate_requirement_ids_are_invalid(tmp_path):
    state, wid, _ = make_workspace(tmp_path)
    twice = [owner(id="22222222-2222-4222-8222-222222222222")] * 2

    normalised, errors = scope.validate_form(state, wid, form(requirements=twice))

    assert len(normalised["requirements"]) == 2
    assert any("used more than once" in error for error in errors)


@pytest.mark.parametrize(
    "requirements",
    [
        pytest.param({"area": "functional"}, id="not-a-list"),
        pytest.param([owner(extra=1)], id="unknown-key"),
        pytest.param([{"area": "functional", "statement": "x"}], id="missing-origin"),
        pytest.param([owner(id=7)], id="non-string-id"),
        pytest.param([owner(id="22222222-2222-4222-8222-22222222222A")], id="uppercase-id"),
        pytest.param([owner(id="22222222222242228222222222222222")], id="unhyphenated-id"),
        pytest.param([owner(statement="   ")], id="blank-statement"),
        pytest.param([owner(statement="x" * 1001)], id="long-statement"),
        pytest.param([owner(statement="\U0001F600" * 501)], id="astral-statement-over-1000-units"),
        pytest.param([owner(source="x" * 4097, area="functional")], id="long-source"),
        pytest.param([owner()] * 65, id="too-many"),
    ],
)
def test_requirement_shape_faults_are_invalid_requests(tmp_path, requirements):
    state, wid, copy = make_workspace(tmp_path)
    before = (git(copy, "rev-parse", "HEAD"), tree_digest(state))

    with pytest.raises(workspace.WorkspaceError) as error:
        scope.save(state, wid, form(requirements=requirements))

    assert error.value.code == "invalid_request"
    assert (git(copy, "rev-parse", "HEAD"), tree_digest(state)) == before


def test_validate_form_returns_the_normalised_form_and_writes_nothing(tmp_path):
    state, wid, copy = make_workspace(tmp_path)
    before = (git(copy, "rev-parse", "HEAD"), tree_digest(state), tree_digest(copy))

    normalised, errors = scope.validate_form(state, wid, form(requirements=[owner()]))

    assert errors == []
    assert set(normalised) == {"summary", "plan", "manifest", "requirements"}
    assert "source_revision" not in normalised["manifest"]
    assert normalised["manifest"]["obligations"][1]["requirement_id"] == str(
        uuid.uuid5(uuid.UUID(wid), "XCHG-002")
    )
    assert (git(copy, "rev-parse", "HEAD"), tree_digest(state), tree_digest(copy)) == before


def test_saved_form_is_the_normalised_form_keyed_by_subject_and_write_once(tmp_path):
    state, wid, _ = make_workspace(tmp_path)
    normalised, _ = scope.validate_form(state, wid, form(requirements=[owner()]))

    saved = scope.save(state, wid, form(requirements=[owner()]))
    digest = saved["subjectDigest"]
    path = state / "workspaces" / wid / "saved" / f"{digest}.json"

    assert scope.saved_form(state, wid, digest) == normalised
    assert scope.current_form(state, wid) == normalised
    before = path.read_bytes()
    again = scope.save(state, wid, form(requirements=[owner()]))
    assert again["committed"] is False and again["subjectDigest"] == digest
    assert path.read_bytes() == before


def test_requirement_and_summary_edits_each_change_the_subject(tmp_path):
    state, wid, _ = make_workspace(tmp_path)
    first = scope.save(state, wid, form())["subjectDigest"]

    with_requirement = scope.save(state, wid, form(requirements=[owner()]))["subjectDigest"]
    reworded = scope.save(state, wid, form(summary="Other summary", requirements=[owner()]))[
        "subjectDigest"
    ]

    assert len({first, with_requirement, reworded}) == 3


def test_diff_covers_every_change_path_and_sorts_them():
    before = {
        "summary": "old",
        "plan": [["a"], ["b"]],
        "manifest": {
            "notes_path": "n/old.md",
            "components": [{"id": "gone", "paths": ["x"]}, {"id": "same", "paths": ["y"]}],
            "obligations": [
                {"id": "O1", "statement": "s", "checks": [["a"]], "source": "d.md"},
                {"id": "O2", "statement": "t", "checks": [["b"]]},
            ],
        },
        "requirements": [{"id": "R1", "area": "functional", "statement": "one", "origin": "intended"}],
    }
    after = {
        "summary": "new",
        "plan": [["a"]],
        "manifest": {
            "notes_path": "n/new.md",
            "components": [{"id": "new", "paths": ["z"]}, {"id": "same", "paths": ["y", "w"]}],
            "obligations": [
                {"id": "O1", "statement": "s2", "checks": [["a"]]},
                {"id": "O3", "statement": "u", "checks": [["c"]]},
            ],
        },
        "requirements": [
            {"id": "R1", "area": "functional", "statement": "one", "origin": "intended", "source": "d.md"},
            {"id": "R2", "area": "data-api", "statement": "two", "origin": "observed"},
        ],
    }

    changes = scope.diff(before, after)

    assert [c["path"] for c in changes] == sorted(c["path"] for c in changes)
    by_path = {c["path"]: c for c in changes}
    assert by_path["summary"] == {"path": "summary", "before": "old", "after": "new"}
    assert by_path["plan/1"] == {"path": "plan/1", "before": ["b"], "after": None}
    assert by_path["notes_path"]["after"] == "n/new.md"
    assert by_path["components/gone"] == {
        "path": "components/gone",
        "before": {"id": "gone", "paths": ["x"]},
        "after": None,
    }
    assert by_path["components/new"]["before"] is None
    assert by_path["components/same"]["after"] == {"id": "same", "paths": ["y", "w"]}
    assert by_path["obligations/O1/statement"] == {
        "path": "obligations/O1/statement",
        "before": "s",
        "after": "s2",
    }
    assert by_path["obligations/O1/source"] == {
        "path": "obligations/O1/source",
        "before": "d.md",
        "after": None,
    }
    assert by_path["obligations/O2"]["after"] is None
    assert by_path["obligations/O3"]["before"] is None
    assert by_path["requirements/R1/source"]["after"] == "d.md"
    assert by_path["requirements/R2"]["after"]["origin"] == "observed"
    assert "requirements/R1" not in by_path and "obligations/O1/checks" not in by_path


def test_a_side_with_no_form_is_empty_so_every_item_is_an_addition():
    after = form(requirements=[{"id": "R1", "area": "functional", "statement": "s", "origin": "intended"}])

    changes = scope.diff(None, after)

    assert {c["path"]: c["before"] for c in changes}["requirements/R1"] is None
    assert all(
        c["before"] is None for c in changes if c["path"].startswith(("requirements/", "obligations/"))
    )
    assert scope.diff(after, after) == []


def test_draft_changes_compare_against_the_empty_saved_form_and_are_replaced(tmp_path):
    state, wid, copy = make_workspace(tmp_path)
    head = git(copy, "rev-parse", "HEAD")
    assert scope.get(state, wid)["changes"] == {"draft": None}
    normalised, _ = scope.validate_form(state, wid, form(requirements=[owner()]))
    scope.store_draft(state, wid, draft_record(wid, "draft-1", head, normalised))

    got = scope.get(state, wid)

    assert got["status"] == "empty" and got["draft"]["operationId"] == "draft-1"
    assert got["dryRun"] == {"status": "none"}
    assert got["changes"]["draft"] == scope.diff(None, normalised)
    paths = {c["path"] for c in got["changes"]["draft"]}
    assert "summary" in paths and f"requirements/{normalised['requirements'][0]['id']}" in paths

    scope.store_draft(state, wid, draft_record(wid, "draft-2", head, form()))
    assert scope.draft(state, wid)["operationId"] == "draft-2"


def test_saved_draft_has_no_changes_and_dry_run_is_kept_per_subject(tmp_path):
    state, wid, _ = make_workspace(tmp_path)
    normalised, _ = scope.validate_form(state, wid, form(requirements=[owner()]))
    saved = scope.save(state, wid, form(requirements=[owner()]))
    subject = saved["subjectDigest"]
    scope.store_draft(state, wid, draft_record(wid, "draft-1", saved["revision"], normalised))
    assert scope.get(state, wid)["changes"]["draft"] == []

    record = {
        "version": 1,
        "workspaceId": wid,
        "subjectDigest": subject,
        "revision": saved["revision"],
        "checks": [],
        "obligations": [],
    }
    scope.store_dry_run(state, wid, record)
    got = scope.get(state, wid)
    assert got["dryRun"] == {"status": "done", "record": record}
    assert scope.dry_run(state, wid, subject) == record

    scope.save(state, wid, form(summary="Changed", requirements=[owner()]))
    after = scope.get(state, wid)
    assert after["dryRun"] == {"status": "none"}
    assert scope.dry_run(state, wid, subject) == record


@pytest.mark.parametrize("digest", ["../escape", "A" * 64, "a" * 63])
def test_digests_that_name_files_must_be_sha256_hex(tmp_path, digest):
    state, wid, _ = make_workspace(tmp_path)

    with pytest.raises(workspace.WorkspaceError) as error:
        scope.dry_run(state, wid, digest)

    assert error.value.code == "invalid_request"


def test_get_reports_requirements_of_the_saved_form(tmp_path):
    state, wid, _ = make_workspace(tmp_path)
    normalised, _ = scope.validate_form(state, wid, form(requirements=[owner()]))
    scope.save(state, wid, form(requirements=[owner()]))

    got = scope.get(state, wid)

    assert got["status"] == "saved" and got["requirements"] == normalised["requirements"]
    assert got["dryRun"] == {"status": "none"} and got["changes"] == {"draft": None}


@pytest.mark.parametrize(
    "edit",
    [
        pytest.param(lambda m: m["components"][0].update(id="bad id"), id="component-id"),
        pytest.param(lambda m: m["components"][0].update(paths="src/engine.rs"), id="component-paths-not-a-list"),
        pytest.param(lambda m: m["components"][0].update(paths=[]), id="component-paths-empty"),
        pytest.param(lambda m: m["components"][0].update(extra=1), id="component-unknown-key"),
        pytest.param(lambda m: m["obligations"][0].pop("id"), id="obligation-without-id"),
        pytest.param(lambda m: m["obligations"][0].update(statement="   "), id="obligation-blank-statement"),
        pytest.param(lambda m: m["obligations"][0].update(requirement_id=GIVEN_ID.upper()), id="obligation-uuid"),
        pytest.param(lambda m: m["obligations"][0].update(assumptions=[1]), id="obligation-assumption-type"),
        pytest.param(lambda m: m.update(components=[{"id": f"c{n}", "paths": ["src/engine.rs"]} for n in range(65)]),
                     id="too-many-components"),
        pytest.param(lambda m: m.update(obligations=[m["obligations"][0]] * 501), id="too-many-obligations"),
        pytest.param(lambda m: m.update(version=2), id="version"),
        pytest.param(lambda m: m.update(notes_path="docs/notes.md"), id="notes-path"),
        pytest.param(lambda m: m.update(source_revision="a" * 40), id="source-revision"),
        pytest.param(
            lambda m: m["obligations"][0].update(witness={"command": PLAN[0], "exit_code": 0, "stdout_line": "FAILED"}),
            id="witness-exit-zero",
        ),
        pytest.param(
            lambda m: m["obligations"][0].update(witness={"command": PLAN[0], "exit_code": 1, "stdout_line": "a\nb"}),
            id="witness-two-lines",
        ),
    ],
)
def test_manifest_outside_the_contract_is_an_invalid_request(tmp_path, edit):
    state, wid, copy = make_workspace(tmp_path)
    before = (git(copy, "rev-parse", "HEAD"), tree_digest(state))
    document = manifest()
    edit(document)

    with pytest.raises(workspace.WorkspaceError) as error:
        scope.save(state, wid, form(manifest=document))

    assert error.value.code == "invalid_request"
    assert (git(copy, "rev-parse", "HEAD"), tree_digest(state)) == before


def test_source_added_after_the_copy_was_made_is_a_validation_error(tmp_path):
    state, wid, copy = make_workspace(tmp_path)
    (copy / "docs" / "notes.md").write_text(NONFUNCTIONAL + "\n")
    git(copy, "add", "docs/notes.md")
    git(copy, "commit", "-m", "add a source")

    result = scope.save(state, wid, form(requirements=[owner(source="docs/notes.md")]))

    assert result["status"] == "invalid"
    assert any("missing Git file: docs/notes.md" in error for error in result["errors"]), result["errors"]


def test_statement_lengths_count_utf16_code_units(tmp_path):
    state, wid, _ = make_workspace(tmp_path)

    normalised, errors = scope.validate_form(state, wid, form(requirements=[owner(statement="\U0001F600" * 500)]))

    assert errors == [] and len(normalised["requirements"]) == 1


def test_diff_skips_items_without_a_string_id():
    before = {"requirements": [5, {"id": 3, "statement": "x"}, {"id": "R1", "statement": "a"}]}
    after = {"requirements": [{"id": "R1", "statement": "b"}]}

    assert scope.diff(before, after) == [
        {"path": "requirements/R1/statement", "before": "a", "after": "b"}
    ]


def test_a_diff_of_two_valid_forms_is_at_most_the_duke_change_bound():
    """The largest diff of two valid forms is 4,418 changes, the bound in duke's scopeChangesSchema:
    summary, notes_path and 32 plan entries, 2 x 64 components, 8 fields of each of 500 obligations and 4 of each of 64 requirements."""
    plan_before = [[f"a{n}"] for n in range(32)]
    plan_after = [[f"b{n}"] for n in range(32)]
    before = {
        "summary": "a", "plan": plan_before,
        "manifest": {"notes_path": "n/a", "components": [{"id": f"c{n}", "paths": ["p"]} for n in range(64)],
                     "obligations": [{"id": f"o{n}", "statement": "s", "source": "a", "components": [],
                                      "depends_on": [], "assumptions": [], "checks": [], "requirement_id": "q"}
                                     for n in range(500)]},
        "requirements": [{"id": f"r{n}", "area": "product", "statement": "s", "origin": "intended", "source": "a"}
                         for n in range(64)],
    }
    after = {
        "summary": "b", "plan": plan_after,
        "manifest": {"notes_path": "m/b", "components": [{"id": f"d{n}", "paths": ["p"]} for n in range(64)],
                     "obligations": [{"id": f"o{n}", "statement": "t", "source": "b", "components": ["c"],
                                      "depends_on": ["d"], "assumptions": ["e"], "checks": [["x"]],
                                      "requirement_id": "w", "witness": {"command": ["x"], "exit_code": 1,
                                                                         "stdout_line": "FAILED"}}
                                     for n in range(500)]},
        "requirements": [{"id": f"r{n}", "area": "data-api", "statement": "t", "origin": "observed", "source": "b"}
                         for n in range(64)],
    }

    assert len(scope.diff(before, after)) == 4418
