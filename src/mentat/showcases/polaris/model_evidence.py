"""Polaris verifier fingerprint, and the reader of its approval and acceptance in the decision journal."""

from pathlib import Path

from mentat import decisions
from mentat.canonical import digest, json_bytes
from mentat.evidence import file_digest, read_run

from .spec import PACK, Spec, load_spec


def pack_digest(spec: Spec) -> str:
    inputs = {"contract": spec.as_dict(), "files": {}}
    files = inputs["files"]
    root = PACK.parent
    for path in sorted([*root.glob("*.py"), *PACK.rglob("*")]):
        relative = path.relative_to(root)
        if (
            path.is_file()
            and path != PACK / "contract.json"
            and not any(part.startswith(".") or part == "__pycache__" for part in relative.parts)
        ):
            files[relative.as_posix()] = file_digest(path)
    for name in (
        "autonomy_config.py",
        "autonomy_git_transaction.py",
        "autonomy_policy.py",
        "autonomy_private_merge.py",
        "autonomy_runtime.py",
        "autonomy_spec_scope.py",
        "autonomy_state.py",
        "canonical.py",
        "claims.py",
        "colima.py",
        "command.py",
        "decisions.py",
        "evidence.py",
        "gitio.py",
        "image.py",
        "image_templates.py",
        "process.py",
        "project.py",
        "project_formal.py",
        "proof_checker.py",
        "proof_lean.py",
        "records.py",
        "runner.py",
        "worker_docker.py",
    ):
        files[f"mentat/{name}"] = file_digest(root.parents[1] / name)
    return digest(json_bytes(inputs))


def _approval_entry(entries: list[dict], contract: str) -> dict:
    approvals = [entry for entry in entries if entry["kind"] == decisions.POLARIS_APPROVAL]
    if not approvals:
        raise ValueError("Approve the current specification before verifying a candidate")
    entry = next((entry for entry in approvals if entry["subject"]["contractDigest"] == contract), None)
    if entry is None:
        raise ValueError("Contract or verifier inputs changed. Check and approve the new digest")
    return entry


def approval(state: Path, contract: str) -> dict:
    entry = _approval_entry(decisions.read(state), contract)
    return {"requestId": entry["requestId"], "entryDigest": entry["digest"], "contractDigest": contract}


def approval_subject(spec_path: Path) -> dict:
    return {"spec": str(spec_path.resolve()), "contractDigest": pack_digest(load_spec(spec_path))}


def acceptance_subject(state: Path, spec_path: Path, run_id: str, entries: list[dict]) -> dict:
    subject = approval_subject(spec_path)
    approved = _approval_entry(entries, subject["contractDigest"])
    _, record = read_run(state, run_id)
    if (
        record.get("kind") != "verification"
        or record.get("status") != "pass"
        or record.get("contract_digest") != subject["contractDigest"]
    ):
        raise ValueError("Only a complete passing run under the current contract can be accepted")
    run_approval = record.get("approval")
    if not isinstance(run_approval, dict) or run_approval.get("entryDigest") != approved["digest"]:
        raise ValueError("Run was verified under another approval. Verify it again under the current approval")
    manifest = (state / "receipts" / run_id).read_text()
    return {**subject, "runId": run_id, "manifest": manifest, "revision": record["revision"],
            "approval": approved["digest"]}
