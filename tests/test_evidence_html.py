"""Integrity checks for saved evidence bundles."""

import pytest

from mentat import evidence

RUN = "a" * 32
REV = "b" * 40
CONTRACT = "c" * 64


@pytest.fixture
def saved(tmp_path):
    state = evidence.state_directory(tmp_path / "state")
    record = {"run_id": RUN, "kind": "project-verification", "schema_version": 2,
              "status": "pass", "revision": REV, "base": "d" * 40,
              "contract_digest": CONTRACT, "runner": "host",
              "claims": [{"id": "claim", "statement": "Claim"}],
              "behavior_skipped": False, "model_checks": [], "cases": []}
    bundle = evidence.save_run(state, record, {"result.json": b"original"})
    return state, bundle


@pytest.mark.parametrize("damage", ["manifest", "artifact", "extra", "artifact-symlink", "manifest-symlink"])
def test_tampered_bundle_fails_integrity(saved, damage, tmp_path):
    state, bundle = saved
    if damage in {"manifest", "artifact", "extra"}:
        name = {"manifest": "manifest.json", "artifact": "result.json", "extra": "extra"}[damage]
        (bundle / name).write_text("changed")
    else:
        path = bundle / ("result.json" if damage == "artifact-symlink" else "manifest.json")
        target = tmp_path / "replacement"
        target.write_bytes(path.read_bytes())
        path.unlink()
        path.symlink_to(target)
    with pytest.raises(ValueError):
        evidence.read_run_snapshot(state, RUN)
