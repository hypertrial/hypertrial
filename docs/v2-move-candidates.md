# Python Move Candidates

The repository layer compares a parent and current pinned snapshot without writing either tree. It reports the two snapshot digests and one entry for each requested old symbol. It indexes every Python file in both snapshots. A parse fault or dynamic module in either index leaves every entry incomplete. Duplicate input symbols are refused by the caller-facing result rather than treated as independent evidence.

A proposed relocation requires the old definition and the current definition to resolve uniquely, have one direct runtime binding each and share kind, source lines and identical complete file bytes and mode. Both files must have different paths, and that exact file content and mode must occur exactly once among Python files in each complete snapshot. Multiple matching files or definitions are ambiguous. Missing, rebound, decorated or dynamically modified definitions are held for a ruling. A function renamed in edited source has no candidate in this bounded report.

A relocated file may resolve imports and globals differently. The report lists paths added, removed or changed in the surrounding snapshot outside the paired files and always marks semantic context as unverified, including when the rest of the snapshot is unchanged. It cannot decide identity, preserve approval or authorize blocking. The application must separately pin the parent and current revision and network, inspect full support and require any necessary owner ruling. Old records remain untouched.

Tests cover unique relocation, duplicate copies in either direction, same-path changes, context changes, faults and dynamic bindings, rebound definitions and unchanged snapshot contents. No target code is executed.

The read-only `get_move_candidates` request takes no extra fields and requires `--repo`. Compare the current network to its exact, still-current predecessor only for a single-parent commit. Refuse unrelated revisions, superseded pins and incomplete exports. Return one entry per distinct prior claim subject with old and candidate locations. Never mutate identity or approval.
