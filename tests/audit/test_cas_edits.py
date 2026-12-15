"""The rules a person's CAS edits must keep: coverage follows scope, merges follow removed claims, and a version that
breaks a reference or a citation is refused whole."""

import pytest
from builders import claim
from helpers import CLAIM_EXAMPLES

from hypertrial.audit.cas import EDITS, Citable, Content, apply_edits
from hypertrial.audit.records import Coverage, CoverageStatus

CITABLE = Citable(
    known=frozenset({"src/queue.py", "README.md"}),
    in_scope=frozenset({"src/queue.py"}),
    lines=lambda path: 20,
)


def content(merges=None):
    return Content(
        claims=[claim(id="c1"), claim(id="c2"), claim(id="c3")],
        coverage={},
        held=[],
        merges=merges or {},
    )


def edits(raw):
    return EDITS.validate_python(raw)


def test_removing_a_claim_redirects_the_merges_that_named_it_to_the_claims_that_absorb_it():
    out = apply_edits(
        content({"c2": ["c1"]}),
        edits([{"op": "remove_claim", "id": "c1", "mergedInto": ["c3"]}]),
        CITABLE,
    )

    assert [record.id for record in out.claims] == ["c2", "c3"]
    assert out.merges == {"c2": ["c3"], "c1": ["c3"]}


def test_removing_a_claim_without_a_target_drops_the_merges_that_named_it():
    out = apply_edits(content({"c2": ["c1"]}), edits([{"op": "remove_claim", "id": "c1"}]), CITABLE)

    assert out.merges == {}


def test_a_new_claim_cannot_reuse_the_id_of_a_merged_claim():
    merged_away = {
        "id": "c9",
        "text": "Again.",
        "kind": "observation",
        "sources": [{"path": "src/queue.py", "lines": [1, 2], "basis": "observation"}],
        "examples": CLAIM_EXAMPLES,
    }
    with pytest.raises(ValueError, match="merged claim"):
        apply_edits(
            content({"c9": ["c1"]}), edits([{"op": "add_claim", "claim": merged_away}]), CITABLE
        )


def test_coverage_of_an_in_scope_path_cannot_be_out_of_scope_and_an_out_of_scope_path_cannot_be_mapped():
    with pytest.raises(ValueError, match="is in scope"):
        apply_edits(
            content(),
            edits([{"op": "set_coverage", "path": "src/queue.py", "status": "out_of_scope"}]),
            CITABLE,
        )
    with pytest.raises(ValueError, match="is out of scope"):
        apply_edits(
            content(),
            edits(
                [
                    {
                        "op": "set_coverage",
                        "path": "README.md",
                        "status": "mapped",
                        "claimIds": ["c1"],
                    }
                ]
            ),
            CITABLE,
        )


def test_a_version_that_breaks_a_reference_or_a_citation_is_refused_whole():
    bad_parent = {
        "id": "c4",
        "parent": "nope",
        "text": "Child.",
        "kind": "observation",
        "sources": [{"path": "src/queue.py", "lines": [1, 2], "basis": "observation"}],
        "examples": CLAIM_EXAMPLES,
    }
    with pytest.raises(ValueError, match="names nope"):
        apply_edits(content(), edits([{"op": "add_claim", "claim": bad_parent}]), CITABLE)

    outside = {
        "id": "c4",
        "text": "Elsewhere.",
        "kind": "observation",
        "sources": [{"path": "docs/x.md", "lines": [1, 1], "basis": "observation"}],
        "examples": CLAIM_EXAMPLES,
    }
    with pytest.raises(ValueError, match="not in the pinned inventory"):
        apply_edits(content(), edits([{"op": "add_claim", "claim": outside}]), CITABLE)


def test_a_valid_edit_returns_the_new_version():
    good = {
        "id": "c4",
        "text": "Fine.",
        "kind": "observation",
        "sources": [{"path": "src/queue.py", "lines": [1, 2], "basis": "observation"}],
        "examples": CLAIM_EXAMPLES,
    }

    out = apply_edits(content(), edits([{"op": "add_claim", "claim": good}]), CITABLE)

    assert [record.id for record in out.claims] == ["c1", "c2", "c3", "c4"]


def test_coverage_cannot_map_a_claim_id_that_does_not_exist():
    with pytest.raises(ValueError, match="do not exist"):
        apply_edits(
            content(),
            edits(
                [
                    {
                        "op": "set_coverage",
                        "path": "src/queue.py",
                        "status": "mapped",
                        "claimIds": ["c99"],
                    }
                ]
            ),
            CITABLE,
        )


def test_removing_the_only_claim_that_maps_a_lock_file_drops_its_entry_and_another_path_becomes_unresolved():
    paths = frozenset({"src/queue.py", "uv.lock", "docs/notes.md"})
    citable = Citable(known=paths, in_scope=paths, lines=lambda path: 20)
    start = Content(
        claims=[claim(id="c1"), claim(id="c2")],
        coverage={
            "uv.lock": Coverage(status=CoverageStatus.MAPPED, claim_ids=["c2"]),
            "docs/notes.md": Coverage(status=CoverageStatus.MAPPED, claim_ids=["c2"]),
        },
        held=[],
        merges={},
    )

    out = apply_edits(start, edits([{"op": "remove_claim", "id": "c2"}]), citable)

    assert "uv.lock" not in out.coverage
    assert out.coverage["docs/notes.md"] == Coverage(status=CoverageStatus.UNRESOLVED)


def test_coverage_of_an_in_scope_lock_file_is_mapped_by_a_claim_or_has_no_entry():
    paths = frozenset({"src/queue.py", "uv.lock"})
    citable = Citable(known=paths, in_scope=paths, lines=lambda path: 20)
    with pytest.raises(ValueError, match="is a lock file"):
        apply_edits(
            content(),
            edits([{"op": "set_coverage", "path": "uv.lock", "status": "unresolved"}]),
            citable,
        )
    out = apply_edits(
        content(),
        edits([{"op": "set_coverage", "path": "uv.lock", "status": "mapped", "claimIds": ["c1"]}]),
        citable,
    )
    assert out.coverage["uv.lock"] == Coverage(status=CoverageStatus.MAPPED, claim_ids=["c1"])
