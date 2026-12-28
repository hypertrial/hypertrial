"""Controls for disposable activation with locally generated test keys."""

import json
import tempfile
import unittest
from pathlib import Path

from activation_trial import (
    activate,
    canonical,
    command,
    make_test_key,
    restore_fixture,
    retire_fixture,
    sha256,
    sign_test_binary,
)


class ActivationTrialTest(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name)
        self.install = self.root / "install"
        self.install.mkdir(mode=0o700)
        self.key, self.allowed = make_test_key(self.root / "keys")
        self.old = self.root / "old"
        self.old.write_bytes(b"old executable")
        self.new = self.root / "new"
        self.new.write_bytes(b"new executable")
        self.old_manifest, self.old_signature = sign_test_binary(
            self.old, self.key, self.root / "keys", "old"
        )
        self.manifest, self.signature = sign_test_binary(
            self.new, self.key, self.root / "keys", "new"
        )

    def apply_old(self):
        return activate(self.install, self.old, self.old_manifest, self.old_signature, self.allowed)

    def apply_new(self, **kwargs):
        return activate(
            self.install, self.new, self.manifest, self.signature, self.allowed, **kwargs
        )

    def signed(self):
        return [(self.old_manifest, self.old_signature), (self.manifest, self.signature)]

    def retire(self, **kwargs):
        return retire_fixture(
            self.install, self.root / "retired", self.signed(), self.allowed, **kwargs
        )

    def restore(self, **kwargs):
        return restore_fixture(
            self.install, self.root / "retired", self.signed(), self.allowed, **kwargs
        )

    def test_interruption_retry_and_signed_rollback(self):
        current = self.apply_old()
        with self.assertRaises(InterruptedError):
            self.apply_new(interrupt="staged")
        self.assertEqual(sha256(current), sha256(self.old))
        self.apply_new()
        self.assertEqual(sha256(current), sha256(self.new))
        self.apply_old()
        self.assertEqual(sha256(current), sha256(self.old))
        with self.assertRaises(InterruptedError):
            self.apply_new(interrupt="activated")
        self.assertEqual(sha256(current), sha256(self.new))
        self.apply_new()

    def test_signature_manifest_and_binary_tampering_are_refused(self):
        current = self.apply_old()
        self.new.write_bytes(b"partial")
        with self.assertRaisesRegex(ValueError, "digest mismatch"):
            self.apply_new()
        self.assertEqual(sha256(current), sha256(self.old))
        self.new.write_bytes(b"new executable")
        self.signature.write_text("invalid signature")
        with self.assertRaisesRegex(ValueError, "signature"):
            self.apply_new()
        self.assertEqual(sha256(current), sha256(self.old))

    def test_wrong_signer_and_signed_unknown_version_are_refused(self):
        current = self.apply_old()
        other_key, _ = make_test_key(self.root / "other")
        other_manifest, other_signature = sign_test_binary(
            self.new, other_key, self.root / "other", "new"
        )
        with self.assertRaisesRegex(ValueError, "signature"):
            activate(self.install, self.new, other_manifest, other_signature, self.allowed)
        version = self.root / "keys/version.json"
        version.write_bytes(canonical({"format": "unknown/2", "binary_sha256": sha256(self.new)}))
        command(["-Y", "sign", "-n", "hypertrial-activation-test-v1", "-f", self.key, version])
        with self.assertRaisesRegex(ValueError, "invalid signed manifest"):
            activate(self.install, self.new, version, Path(str(version) + ".sig"), self.allowed)
        self.assertEqual(sha256(current), sha256(self.old))

    def test_path_collisions_and_invalid_active_binary_are_refused(self):
        current = self.apply_old()
        slot = self.install / "slots" / sha256(self.new)
        slot.symlink_to(self.old)
        with self.assertRaisesRegex(ValueError, "slot collision"):
            self.apply_new()
        slot.unlink()
        current.resolve().write_bytes(b"altered")
        with self.assertRaisesRegex(ValueError, "active binary is invalid"):
            self.apply_new()
        self.assertEqual(json.loads(self.manifest.read_bytes())["binary_sha256"], sha256(self.new))

    def test_active_file_and_external_target_collisions_are_refused(self):
        current = self.install / "current"
        current.write_text("owned file")
        with self.assertRaisesRegex(ValueError, "active path collision"):
            self.apply_new()
        self.assertEqual(current.read_text(), "owned file")
        current.unlink()
        current.symlink_to(self.old)
        with self.assertRaisesRegex(ValueError, "unsafe active target"):
            self.apply_new()

    def test_retirement_retry_restoration_and_external_state(self):
        self.apply_old()
        self.apply_new()
        history = self.root / "history"
        history.write_bytes(b"historical evidence")
        owner = self.root / "owner"
        owner.write_bytes(b"personal decisions")
        snapshots = (sha256(history), sha256(owner))
        with self.assertRaises(InterruptedError):
            self.retire(interrupt="before")
        self.assertEqual(sha256(self.install / "current"), sha256(self.new))
        with self.assertRaises(InterruptedError):
            self.retire(interrupt="after")
        self.assertFalse(self.install.exists())
        self.assertEqual(sha256(self.retire() / "current"), sha256(self.new))
        with self.assertRaises(InterruptedError):
            self.restore(interrupt="after")
        self.assertEqual(sha256(self.restore() / "current"), sha256(self.new))
        self.assertEqual((sha256(history), sha256(owner)), snapshots)

    def test_retirement_refuses_foreign_content_and_collisions(self):
        self.apply_old()
        self.apply_new()
        retired = self.root / "retired"
        retired.mkdir()
        with self.assertRaisesRegex(ValueError, "collision"):
            self.retire()
        retired.rmdir()
        foreign = self.install / "other"
        foreign.write_bytes(b"leave untouched")
        with self.assertRaisesRegex(ValueError, "unexpected activation contents"):
            self.retire()
        self.assertEqual(foreign.read_bytes(), b"leave untouched")
        foreign.unlink()
        foreign = self.install / "slots/foreign"
        foreign.write_bytes(b"leave untouched")
        with self.assertRaisesRegex(ValueError, "unexpected binary slots"):
            self.retire()
        self.assertEqual(foreign.read_bytes(), b"leave untouched")

    def test_retirement_refuses_altered_slots_and_untrusted_links(self):
        self.apply_old()
        self.apply_new()
        slot = self.install / "slots" / sha256(self.old)
        slot.write_bytes(b"altered")
        with self.assertRaisesRegex(ValueError, "invalid binary slot"):
            self.retire()
        slot.unlink()
        slot.symlink_to(self.old)
        with self.assertRaisesRegex(ValueError, "invalid binary slot"):
            self.retire()
        slot.unlink()
        slot.write_bytes(self.old.read_bytes())
        current = self.install / "current"
        current.unlink()
        current.symlink_to(self.old)
        with self.assertRaisesRegex(ValueError, "invalid active target"):
            self.retire()
        self.assertFalse((self.root / "retired").exists())

    def test_retirement_requires_all_valid_signed_manifests(self):
        self.apply_old()
        self.apply_new()
        with self.assertRaisesRegex(ValueError, "unexpected binary slots"):
            retire_fixture(self.install, self.root / "retired", self.signed()[:1], self.allowed)
        self.signature.write_text("invalid")
        with self.assertRaisesRegex(ValueError, "signature"):
            self.retire()
        self.assertEqual(sha256(self.install / "current"), sha256(self.new))

    def test_retirement_refuses_linked_trust_inputs_and_contested_lock(self):
        self.apply_old()
        self.apply_new()
        linked_manifest = self.root / "linked-manifest"
        linked_manifest.symlink_to(self.old_manifest)
        with self.assertRaisesRegex(ValueError, "invalid signed manifest"):
            retire_fixture(
                self.install,
                self.root / "retired",
                [(linked_manifest, self.old_signature), self.signed()[1]],
                self.allowed,
            )
        linked_allowed = self.root / "linked-allowed"
        linked_allowed.symlink_to(self.allowed)
        with self.assertRaisesRegex(ValueError, "invalid allowed signers"):
            retire_fixture(self.install, self.root / "retired", self.signed(), linked_allowed)
        lock = self.root / ".activation-retirement-lock"
        lock.mkdir()
        with self.assertRaisesRegex(ValueError, "locked"):
            self.retire()
        self.assertTrue(lock.is_dir())
        self.assertEqual(sha256(self.install / "current"), sha256(self.new))


if __name__ == "__main__":
    unittest.main()
