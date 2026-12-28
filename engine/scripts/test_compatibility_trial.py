"""Contract checks for the disposable compatibility trial, with fake CLIs."""

import json
import tempfile
import unittest
from pathlib import Path

from compatibility_trial import trial


class CompatibilityTrialTest(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name)
        self.old_state = self.store("old-state")
        self.new_state = self.store("new-state")
        self.old = self.binary("old", "normal")
        self.new = self.binary("new", "normal")

    def store(self, name):
        root = self.root / name
        rev = root / "targets/waiting-queue/revisions/rev1"
        rev.mkdir(parents=True)
        (rev / "HEAD").write_text("synthetic")
        return root

    def binary(self, name, behavior):
        path = self.root / name
        path.write_text(
            "#!/usr/bin/env python3\n"
            "import json,pathlib,sys\n"
            f"behavior = {behavior!r}\n"
            "if sys.argv[1] == 'verify':\n"
            "    if behavior == 'write':\n"
            "        p=pathlib.Path(sys.argv[sys.argv.index('--state')+1])/'injected'\n"
            "        p.write_text('unexpected')\n"
            "    print(json.dumps({'ok':True,'faults':[]}))\n"
            "else:\n"
            "    revision=sys.argv[sys.argv.index('--revision')+1]\n"
            "    print(json.dumps({'report':{'revision':revision,'finding':behavior == 'drift'}}))\n"
        )
        path.chmod(0o700)
        return path

    def test_identical_reports_and_atomic_replacement(self):
        result = trial(self.old, self.new, self.old_state, self.new_state)
        self.assertTrue(result["stores"]["reference_created"]["reports_match"])
        self.assertEqual(result["activation"], "partial rejected, upgrade and rollback passed")
        self.assertEqual(
            result["retirement"], "interrupted retirement retried, restored and state preserved"
        )
        self.assertNotEqual(result["old_sha256"], "")
        self.assertEqual(json.loads(json.dumps(result)), result)

    def test_rejects_changed_report(self):
        self.new = self.binary("new", "drift")
        with self.assertRaisesRegex(ValueError, "reports changed"):
            trial(self.old, self.new, self.old_state, self.new_state)

    def test_rejects_a_store_write(self):
        self.new = self.binary("new", "write")
        with self.assertRaisesRegex(ValueError, "modified"):
            trial(self.old, self.new, self.old_state, self.new_state)


if __name__ == "__main__":
    unittest.main()
