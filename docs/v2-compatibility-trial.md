# Offline binary compatibility trial

The trial compares two explicitly supplied local CLI binaries against copied synthetic evidence stores made by their respective versions. It verifies the stores, reads every stored report and checks the evidence bytes after each read. It also stages a truncated binary in a disposable directory, confirms that a digest mismatch prevents activation, then activates the full new binary and rolls back to the old one.

Run the generator tests with fake model and runner ports only. The exporter uses the reference revision's existing scripted end-to-end fixture. It requires a clean disposable checkout pinned to `b45862606ff2b5e03bc0f950a6f1a0c38a854739`, temporarily adds one test file and removes it afterward. The output path must not exist. Build the reference CLI offline in that checkout. At the candidate revision use `synthetic_commit_history_survives_two_outages_and_resumes` with a fresh `DEMO_OUT`. Neither fixture exercises a provider, a VM or target code. Keep these outputs out of production stores.

```sh
python3 engine/scripts/export_reference_fixture.py \
  --reference /path/to/clean/reference-checkout \
  --output /path/to/new/reference-fixture \
  --target-dir /path/to/reference-target
```

The output contains `state/`. The current fixture instructions are in `engine/crates/orchestration/tests/continuous/README.md`. Run `python3 -m unittest discover -s engine/scripts -p 'test_compatibility_trial.py'` for the trial's positive and negative controls.

```sh
python3 engine/scripts/compatibility_trial.py \
  --old /path/to/reference/hypertrial \
  --new /path/to/candidate/hypertrial \
  --old-state /path/to/reference-fixture/state \
  --new-state /path/to/candidate-fixture/state
```

The trial prints SHA-256 digests of both binary inputs, revision counts, pass or held for each binary and store, equality of reports where both can read, and activation results. A held read is retained in the output and must be investigated before drawing a compatibility conclusion. Source and compiler provenance must be recorded separately.

The activation simulation exercises only atomic replacement of local symlinks after checking an executable digest. It does not simulate a process crash, data migration, OS installation, signing, a real release, credential handling, v1 stores, personal approvals or a production rollback. The current format remains a prototype. Preserving a historical store for reading does not convert it into an active network or invent a decision.

## Development Result

An offline trial compared a CLI built from `b4586260` against one built from `5efb6ecf`. The reference-generated store contained four revision heads. The newer scripted store contained eight. Both executables verified and read every report from each store, and corresponding JSON results matched. Each copied store retained its exact file inventory and digests. A partial staged binary was rejected. Historical reports remained identical after switching to the new binary and after switching back.

The fixture generator and old end-to-end test were repeated successfully. Three local negative and positive checks passed. Binary SHA-256 values were `40a856c5b2010fa48d81066be7c3cf2fd6114e3e8ab11e4f7c0a2fb8d7591785` and `8041229f1aff4e7828332709ae60fcb0b882b5d00db5a1abe9b73ef7bc41c1af`. The newer store was produced by an earlier development revision, not by a release candidate. Treat this as development evidence only.
