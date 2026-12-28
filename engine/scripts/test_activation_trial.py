"""Controls for disposable activation with locally generated test keys."""

import json
import tempfile
import unittest
from pathlib import Path

from activation_trial import activate, canonical, command, make_test_key, sha256, sign_test_binary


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


if __name__ == "__main__":
    unittest.main()
