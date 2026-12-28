"""Disposable, test-key-only activation exercise for compatibility trials.

This module is a development fixture. It is not a production installer.
"""

import hashlib
import json
import os
import re
import shutil
import subprocess
import tempfile
from pathlib import Path

NAMESPACE = "hypertrial-activation-test-v1"
IDENTITY = "hypertrial-test"
FORMAT = "hypertrial-test-activation/1"
SSH_KEYGEN = "/usr/bin/ssh-keygen"


def sha256(path):
    digest = hashlib.sha256()
    with path.open("rb") as handle:
        for chunk in iter(lambda: handle.read(1024 * 1024), b""):
            digest.update(chunk)
    return digest.hexdigest()


def canonical(value):
    return json.dumps(value, sort_keys=True, separators=(",", ":")).encode()


def command(args, *, data=None):
    result = subprocess.run(
        [SSH_KEYGEN, *map(str, args)],
        input=data,
        capture_output=True,
        check=False,
        timeout=30,
        env={"PATH": "/usr/bin:/bin"},
    )
    if result.returncode:
        raise ValueError("test signature operation failed")
    return result.stdout


def make_test_key(directory):
    """Create a fresh disposable Ed25519 key and a private allowed-signers file."""
    directory = Path(directory)
    directory.mkdir(mode=0o700)
    key = directory / "test-key"
    command(["-q", "-t", "ed25519", "-N", "", "-f", key])
    public = key.with_suffix(".pub").read_text().strip().split()
    if len(public) < 2 or public[0] != "ssh-ed25519":
        raise ValueError("invalid generated test key")
    allowed = directory / "allowed-signers"
    allowed.write_text(f"{IDENTITY} {public[0]} {public[1]}\n")
    allowed.chmod(0o600)
    return key, allowed


def sign_test_binary(binary, key, directory, name):
    """Create an exact signed manifest using a key created for this trial."""
    directory = Path(directory)
    manifest = directory / f"{name}.json"
    manifest.write_bytes(canonical({"format": FORMAT, "binary_sha256": sha256(binary)}))
    command(["-Y", "sign", "-n", NAMESPACE, "-f", key, manifest])
    return manifest, Path(str(manifest) + ".sig")


def verify_manifest(manifest, signature, allowed):
    data = manifest.read_bytes()
    if len(data) > 4096 or not signature.is_file() or signature.is_symlink():
        raise ValueError("invalid signed manifest")
    try:
        value = json.loads(data)
    except (ValueError, UnicodeDecodeError) as error:
        raise ValueError("invalid signed manifest") from error
    if (
        not isinstance(value, dict)
        or set(value) != {"format", "binary_sha256"}
        or value["format"] != FORMAT
        or not isinstance(value["binary_sha256"], str)
        or not re.fullmatch(r"[0-9a-f]{64}", value["binary_sha256"])
        or canonical(value) != data
    ):
        raise ValueError("invalid signed manifest")
    command(
        ["-Y", "verify", "-f", allowed, "-I", IDENTITY, "-n", NAMESPACE, "-s", signature], data=data
    )
    return value["binary_sha256"]


def sync_directory(path):
    fd = os.open(path, os.O_RDONLY)
    try:
        os.fsync(fd)
    finally:
        os.close(fd)


def activate(root, binary, manifest, signature, allowed, *, interrupt=None):
    """Stage and atomically activate a signed test binary in a disposable root.

    `interrupt` exposes two deterministic crash boundaries for tests. An
    interrupted operation may be retried using the same signed input.
    """
    root = Path(root)
    if root.is_symlink() or not root.is_dir():
        raise ValueError("invalid activation root")
    slots = root / "slots"
    slots.mkdir(mode=0o700, exist_ok=True)
    if slots.is_symlink() or not slots.is_dir():
        raise ValueError("unsafe slots directory")
    expected = verify_manifest(manifest, signature, allowed)
    if binary.is_symlink() or not binary.is_file() or sha256(binary) != expected:
        raise ValueError("binary digest mismatch")
    slot = slots / expected
    if slot.exists() or slot.is_symlink():
        if slot.is_symlink() or not slot.is_file() or sha256(slot) != expected:
            raise ValueError("binary slot collision")
    else:
        with tempfile.NamedTemporaryFile(dir=slots, prefix=".staging-", delete=False) as staged:
            name = Path(staged.name)
            try:
                with binary.open("rb") as source:
                    shutil.copyfileobj(source, staged)
                staged.flush()
                os.fchmod(staged.fileno(), 0o700)
                os.fsync(staged.fileno())
                if sha256(name) != expected:
                    raise ValueError("staged binary digest mismatch")
                # link refuses to replace an unexpected existing slot.
                os.link(name, slot)
                name.unlink()
                sync_directory(slots)
            finally:
                if name.exists():
                    name.unlink()
    current = root / "current"
    if current.exists() or current.is_symlink():
        if not current.is_symlink():
            raise ValueError("active path collision")
        target = os.readlink(current)
        if not re.fullmatch(r"slots/[0-9a-f]{64}", target):
            raise ValueError("unsafe active target")
        active = root / target
        if active.is_symlink() or not active.is_file() or sha256(active) != Path(target).name:
            raise ValueError("active binary is invalid")
    if interrupt == "staged":
        raise InterruptedError("interrupted before activation")
    # A unique, local temporary link prevents collisions from replacing files.
    with tempfile.TemporaryDirectory(dir=root, prefix=".switch-") as temp:
        pending = Path(temp) / "current"
        pending.symlink_to(f"slots/{expected}")
        os.replace(pending, current)
        sync_directory(root)
    if interrupt == "activated":
        raise InterruptedError("interrupted after activation")
    return current


def _validate_retirement(root, signed, allowed):
    """Validate the complete disposable activation directory before moving it."""
    allowed = Path(allowed)
    if allowed.is_symlink() or not allowed.is_file():
        raise ValueError("invalid allowed signers")
    if root.is_symlink() or not root.is_dir():
        raise ValueError("invalid activation root")
    if {p.name for p in root.iterdir()} != {"slots", "current"}:
        raise ValueError("unexpected activation contents")
    slots = root / "slots"
    if slots.is_symlink() or not slots.is_dir():
        raise ValueError("unsafe slots directory")
    expected = set()
    for manifest, signature in signed:
        manifest, signature = Path(manifest), Path(signature)
        if manifest.is_symlink() or not manifest.is_file():
            raise ValueError("invalid signed manifest")
        expected.add(verify_manifest(manifest, signature, allowed))
    if not expected or {p.name for p in slots.iterdir()} != expected:
        raise ValueError("unexpected binary slots")
    for name in expected:
        slot = slots / name
        if slot.is_symlink() or not slot.is_file() or sha256(slot) != name:
            raise ValueError("invalid binary slot")
    current = root / "current"
    if not current.is_symlink():
        raise ValueError("invalid active pointer")
    target = os.readlink(current)
    if not re.fullmatch(r"slots/[0-9a-f]{64}", target) or target[6:] not in expected:
        raise ValueError("invalid active target")


def _move_fixture(source, destination, signed, allowed, interrupt):
    """Move a checked fixture under a cooperating writer lock; never delete slots."""
    if interrupt not in (None, "before", "after"):
        raise ValueError("invalid interruption point")
    source, destination = Path(source), Path(destination)
    if source.parent != destination.parent or source == destination:
        raise ValueError("fixture paths must be distinct siblings")
    parent = source.parent
    if parent.is_symlink() or not parent.is_dir():
        raise ValueError("invalid fixture parent")
    lock = parent / ".activation-retirement-lock"
    try:
        lock.mkdir(mode=0o700)
    except FileExistsError as error:
        raise ValueError("retirement is locked") from error
    try:
        source_present = source.exists() or source.is_symlink()
        destination_present = destination.exists() or destination.is_symlink()
        if source_present and destination_present:
            raise ValueError("retirement destination collision")
        if not source_present:
            if not destination_present:
                raise ValueError("activation fixture missing")
            _validate_retirement(destination, signed, allowed)
            return destination
        _validate_retirement(source, signed, allowed)
        if interrupt == "before":
            raise InterruptedError("interrupted before retirement move")
        os.rename(source, destination)
        sync_directory(parent)
        if interrupt == "after":
            raise InterruptedError("interrupted after retirement move")
        return destination
    finally:
        lock.rmdir()


def retire_fixture(root, retired, signed, allowed, *, interrupt=None):
    """Atomically retire a signed disposable fixture to an unused sibling."""
    return _move_fixture(root, retired, signed, allowed, interrupt)


def restore_fixture(root, retired, signed, allowed, *, interrupt=None):
    """Restore a previously retired fixture after checking its signed contents."""
    return _move_fixture(retired, root, signed, allowed, interrupt)
