"""M10 bridge: the method set, strict parameters, Polaris decisions refused over the bridge, and real outputs that match
the fixture examples. The Polaris journal entry example belongs to the Polaris tests, not to this file.
"""

import json
import re
import shutil
from pathlib import Path

import pytest
from helpers import commit
from test_bridge import approve, quickstart, verify_run  # noqa: F401
from test_bridge_s1 import same_shape

from mentat.bridge import METHODS, Bridge

FIXTURE = json.loads((Path(__file__).parent / "fixtures/duke-bridge-v2.json").read_text())
EXAMPLES = FIXTURE["examples"]
SHA = "a" * 40
RUN = "a" * 32


def normalized(value, repo):
    """The value with only the environment-dependent parts replaced: the repository path, and every revision and digest."""
    text = json.dumps(value).replace(str(repo.resolve()), "/project")
    return json.loads(re.sub(r"\b(?:[0-9a-f]{64}|[0-9a-f]{40})\b", "<hex>", text))


def test_fixture_method_set_equals_the_bridge_methods():
    assert set(FIXTURE["methods"]) == set(METHODS)
    assert {"spec.check", "spec.importOpenspec", "evidence.compare", "evidence.inspect"} <= set(METHODS)
    assert {"specification.get", "evidence.compareScoped"}.isdisjoint(METHODS)


@pytest.mark.parametrize("method, params", [
    ("evidence.export", {"runId": RUN, "out": "/exports/x", "repo": "/repo"}),
    ("evidence.export", {"runId": RUN, "out": "/exports/x", "base": SHA}),
    ("evidence.export", {"campaignId": RUN, "out": "/exports/x", "repo": "/repo"}),
    ("evidence.compare", {"repo": "/repo", "before": {}, "after": {}, "base": SHA}),
    ("spec.check", {"repo": "/repo", "base": SHA, "revision": SHA}),
    ("spec.importOpenspec", {"repo": "/repo", "base": SHA, "against": "approved"}),
])
def test_unexpected_parameters_are_refused_before_any_state_is_touched(tmp_path, method, params):
    with pytest.raises(ValueError, match="Unexpected method parameters"):
        Bridge(tmp_path / "state").call(method, params)
    assert not (tmp_path / "state").exists()


@pytest.mark.parametrize("method", ["specification.get", "evidence.compareScoped"])
def test_removed_methods_are_unsupported(tmp_path, method):
    with pytest.raises(NotImplementedError, match="Unsupported method"):
        Bridge(tmp_path / "state").call(method, {"repo": "/repo", "base": SHA})


def test_spec_check_reads_without_creating_state(quickstart):  # noqa: F811
    _, state, scope, _ = quickstart
    Bridge(state).call("spec.check", scope)
    Bridge(state).call("spec.check", {**scope, "against": "approved"})
    assert not state.exists()


@pytest.mark.parametrize("kind", ["polaris.approval", "polaris.acceptance", "polaris.unknown"])
def test_polaris_decisions_are_refused_by_decision_prepare(quickstart, kind):  # noqa: F811
    _, state, _, _ = quickstart
    with pytest.raises(ValueError, match="Polaris decisions are made in the terminal"):
        Bridge(state).call("decision.prepare", {"requestId": "polaris-request", "kind": kind})
    assert not state.exists()


def test_real_outputs_contain_the_fixture_examples(quickstart, tmp_path):  # noqa: F811
    repo, state, scope, revision = quickstart
    bridge = Bridge(state)
    approve(bridge, scope)
    run_id = verify_run(repo, state, scope, revision)
    record = bridge.call("runs.get", {"runId": run_id})["record"]
    ref = {"runId": run_id, "base": scope["base"], "revision": revision,
           "contractDigest": record["contract_digest"]}

    # spec.check and openspecEmpty are compared exactly, after normalized(). The openspecDraft example names its own spec
    # text, so it is compared by shape only.
    first = bridge.call("spec.check", scope)
    assert normalized(first, repo) == normalized(EXAMPLES["specCheckFirst"], repo) and first["delta"] is None

    contract = repo / ".mentat/contract.json"
    document = json.loads(contract.read_text())
    document["claims"][0]["statement"] = "Changed example statement"
    contract.write_text(json.dumps(document, indent=2) + "\n")
    changed = commit(repo, "change one claim")
    changes = bridge.call("spec.check", {"repo": str(repo), "base": changed, "against": scope["base"]})
    assert normalized(changes, repo) == normalized(EXAMPLES["specCheckChanged"], repo)
    assert changes["delta"]["against"] == scope["base"]
    approved = bridge.call("spec.check", {"repo": str(repo), "base": changed, "against": "approved"})
    assert approved["delta"]["against"] == scope["base"]

    empty = bridge.call("spec.importOpenspec", {"repo": str(repo), "base": scope["base"]})
    assert normalized(empty, repo) == normalized(EXAMPLES["openspecEmpty"], repo)

    spec = repo / "openspec/specs/exchange/spec.md"
    spec.parent.mkdir(parents=True)
    spec.write_text("# Exchange\n\n### Requirement: Login\nUsers sign in.\n\n#### Scenario: Success\n- Then accepted\n")
    drafted = commit(repo, "add an openspec capability")
    draft = bridge.call("spec.importOpenspec", {"repo": str(repo), "base": drafted})
    assert same_shape(draft, EXAMPLES["openspecDraft"]) and draft["claims"]

    out = tmp_path / "bundle"
    exported = bridge.call("evidence.export", {"runId": run_id, "out": str(out)})
    assert same_shape(exported, EXAMPLES["evidenceExportRunResult"])
    passed = bridge.call("evidence.verify", {"path": str(out)})
    assert passed["status"] == "pass" and same_shape(passed, EXAMPLES["evidenceVerifyRunPass"])

    tampered = tmp_path / "tampered"
    shutil.copytree(out, tampered)
    manifest = tampered / "runs" / run_id / "manifest.json"
    manifest.write_bytes(manifest.read_bytes() + b" ")
    failed = bridge.call("evidence.verify", {"path": str(tampered)})
    assert failed["status"] == "violation" and same_shape(failed, EXAMPLES["evidenceVerifyRunViolation"])

    comparison = bridge.call("evidence.compare", {"repo": str(repo), "before": ref, "after": ref})
    assert same_shape(comparison, EXAMPLES["evidenceCompare"])
