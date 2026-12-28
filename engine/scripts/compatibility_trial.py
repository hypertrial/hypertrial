"""Exercise two offline Hypertrial binaries against disposable synthetic stores.

No target code, runner, model provider or credential is used. Inputs must be
synthetic. Run from any directory with explicit old/new binary and store paths.
"""

import argparse
import hashlib
import json
import shutil
import subprocess
import tempfile
from pathlib import Path

from activation_trial import (
    activate,
    make_test_key,
    restore_fixture,
    retire_fixture,
    sign_test_binary,
)


def digest(path):
    h = hashlib.sha256()
    with path.open("rb") as f:
        for block in iter(lambda: f.read(1024 * 1024), b""):
            h.update(block)
    return h.hexdigest()


def inventory(root):
    output = {}
    for p in sorted(root.rglob("*")):
        if p.is_symlink():
            raise ValueError("fixture contains a symlink")
        if p.is_file():
            output[str(p.relative_to(root))] = digest(p)
    return output


def run(*args):
    completed = subprocess.run(args, text=True, capture_output=True, timeout=60, check=False)
    if completed.returncode:
        raise ValueError(
            f"command failed: {args[1]} exit {completed.returncode}: {completed.stderr[:500]}"
        )
    return json.loads(completed.stdout)


def observe(binary, state, revisions):
    check = run(binary, "verify", "--state", state, "--target", "waiting-queue")
    if check.get("ok") is not True or check.get("faults"):
        raise ValueError(f"store verification failed: {check}")
    reports = {}
    for revision in revisions:
        report = run(
            binary, "report", "--state", state, "--target", "waiting-queue", "--revision", revision
        )
        if report.get("report", {}).get("revision") != revision:
            raise ValueError("report revision mismatch")
        reports[revision] = report
    return {"verify": check, "reports": reports}


def trial(old, new, old_state, new_state):
    manifest = {"old_sha256": digest(old), "new_sha256": digest(new), "stores": {}}
    with tempfile.TemporaryDirectory(prefix="hypertrial-compat-") as dirname:
        root = Path(dirname).resolve()
        binaries = root / "binaries"
        binaries.mkdir()
        old_slot = binaries / "old"
        new_slot = binaries / "new"
        shutil.copy2(old, old_slot)
        activation_root = root / "activation"
        activation_root.mkdir(mode=0o700)
        signing_root = root / "signing"
        key, allowed = make_test_key(signing_root)
        old_manifest, old_signature = sign_test_binary(old, key, signing_root, "old")
        new_manifest, new_signature = sign_test_binary(new, key, signing_root, "new")
        active = activate(activation_root, old_slot, old_manifest, old_signature, allowed)

        for label, source in (("reference_created", old_state), ("current_created", new_state)):
            fixture = root / label
            shutil.copytree(source, fixture, symlinks=True)
            before = inventory(fixture)
            revisions = sorted(
                p.parent.name for p in (fixture / "targets/waiting-queue/revisions").glob("*/HEAD")
            )
            if not revisions:
                raise ValueError("fixture has no revisions")
            manifest["stores"][label] = {"revisions": len(revisions), "observations": {}}
            for binary_label, binary in (("old", old_slot), ("new", new)):
                try:
                    result = observe(binary, fixture, revisions)
                    manifest["stores"][label]["observations"][binary_label] = {
                        "status": "pass",
                        "result": result,
                    }
                except ValueError as e:
                    manifest["stores"][label]["observations"][binary_label] = {
                        "status": "held",
                        "reason": str(e),
                    }
                if before != inventory(fixture):
                    raise ValueError(f"{binary_label} modified {label} store")
            left, right = (manifest["stores"][label]["observations"][k] for k in ("old", "new"))
            if left["status"] == right["status"] == "pass":
                if left["result"] != right["result"]:
                    raise ValueError(f"{label} reports changed across versions")
                left.pop("result")
                right.pop("result")
                manifest["stores"][label]["reports_match"] = True
            else:
                left.pop("result", None)
                right.pop("result", None)

        # Exercise the active executable around an interrupted replacement.
        reference = root / "reference_created"
        reference_before = inventory(reference)
        revisions = sorted(
            p.parent.name for p in (reference / "targets/waiting-queue/revisions").glob("*/HEAD")
        )
        original = observe(active, reference, revisions)
        # A partial staged binary must never displace the active reference binary.
        new_slot.write_bytes(new.read_bytes()[:64])
        try:
            activate(activation_root, new_slot, new_manifest, new_signature, allowed)
        except ValueError:
            pass
        else:
            raise ValueError("partial staging was accepted")
        if (
            digest(active) != manifest["old_sha256"]
            or observe(active, reference, revisions) != original
        ):
            raise ValueError("failed staging changed active behavior")
        shutil.copy2(new, new_slot)
        try:
            activate(
                activation_root, new_slot, new_manifest, new_signature, allowed, interrupt="staged"
            )
        except InterruptedError:
            pass
        else:
            raise ValueError("interruption was not exercised")
        if (
            digest(active) != manifest["old_sha256"]
            or observe(active, reference, revisions) != original
        ):
            raise ValueError("interrupted staging changed active behavior")
        activate(activation_root, new_slot, new_manifest, new_signature, allowed)
        if (
            digest(active) != manifest["new_sha256"]
            or observe(active, reference, revisions) != original
        ):
            raise ValueError("upgrade activation changed historical reports")
        activate(activation_root, old_slot, old_manifest, old_signature, allowed)
        if (
            digest(active) != manifest["old_sha256"]
            or observe(active, reference, revisions) != original
        ):
            raise ValueError("rollback changed historical reports")
        if reference_before != inventory(reference):
            raise ValueError("activation modified the historical store")
        # Retire only the disposable activation directory. The stores and the
        # synthetic owner state remain siblings and must keep their exact bytes.
        owner_state = root / "owner-state"
        owner_state.mkdir(mode=0o700)
        (owner_state / "decisions.json").write_text('{"synthetic":true}')
        protected = (reference, root / "current_created", owner_state)
        before_retirement = [inventory(path) for path in protected]
        retired = root / "retired-activation"
        signed = [(old_manifest, old_signature), (new_manifest, new_signature)]
        try:
            retire_fixture(activation_root, retired, signed, allowed, interrupt="after")
        except InterruptedError:
            pass
        else:
            raise ValueError("retirement interruption was not exercised")
        if activation_root.exists() or digest(retired / "current") != manifest["old_sha256"]:
            raise ValueError("retirement did not preserve the active binary")
        retire_fixture(activation_root, retired, signed, allowed)
        restore_fixture(activation_root, retired, signed, allowed)
        if (
            digest(active) != manifest["old_sha256"]
            or observe(active, reference, revisions) != original
        ):
            raise ValueError("retirement restore changed historical reports")
        if before_retirement != [inventory(path) for path in protected]:
            raise ValueError("retirement changed protected state")
        manifest["activation"] = "partial rejected, upgrade and rollback passed"
        manifest["activation_signing"] = "ephemeral test key, interrupted staging retried"
        manifest["retirement"] = "interrupted retirement retried, restored and state preserved"
    return manifest


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("old", "new", "old-state", "new-state"):
        parser.add_argument(f"--{name}", required=True, type=Path)
    args = parser.parse_args()
    result = trial(
        *(x.resolve(strict=True) for x in (args.old, args.new, args.old_state, args.new_state))
    )
    print(json.dumps(result, indent=2, sort_keys=True))
    if any(
        observation["status"] != "pass"
        for store in result["stores"].values()
        for observation in store["observations"].values()
    ):
        raise SystemExit(1)


if __name__ == "__main__":
    main()
