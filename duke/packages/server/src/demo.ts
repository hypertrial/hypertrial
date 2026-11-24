import { mkdir, writeFile, chmod } from 'node:fs/promises';
import { join } from 'node:path';
import { randomUUID } from 'node:crypto';
import { git } from './git.js';

export async function createDemo(dataDir: string) {
  const repo = join(dataDir, 'demos', `clamp-${randomUUID().slice(0, 8)}`);
  await mkdir(join(repo, '.mentat'), { recursive: true, mode: 0o700 });
  const contract = {
    version: 1,
    claims: [{ id: 'clamp', statement: 'Map integer inputs to 0 through 2 and preserve values already in range.', assumptions: ['Inputs are integers from -3 through 3.'] }],
    formal: [{ id: 'clamp-model', claim: 'clamp', engine: 'z3', source: 'clamp.smt2', expected: 'unsat', counterexample: 'counterexample.smt2' }],
    behavior: [{ id: 'clamp-cli', claim: 'clamp', argv: ['/bin/sh', '{checks}/check.sh'], artifacts: ['counterexample.txt'] }],
    docker_image: 'alpine@sha256:4b7ce07002c69e8f3d704a9c5d6fd3053be500b7f1c69fc0d80990c2ad8dd412', allow_host: true,
  };
  await writeFile(join(repo, '.mentat/contract.json'), JSON.stringify(contract, null, 2) + '\n');
  await writeFile(join(repo, '.mentat/clamp.smt2'), '(declare-const x Int)\n(assert (and (<= (- 3) x) (<= x 3)))\n(define-fun clamp ((n Int)) Int (ite (< n 0) 0 (ite (> n 2) 2 n)))\n');
  await writeFile(join(repo, '.mentat/counterexample.smt2'), '(assert (or (and (< x 0) (distinct (clamp x) 0)) (and (<= 0 x) (<= x 2) (distinct (clamp x) x)) (and (> x 2) (distinct (clamp x) 2))))\n');
  await writeFile(join(repo, '.mentat/check.sh'), 'set -eu\nfor input in -3 -2 -1 0 1 2 3; do\n case "$input" in -*) expected=0 ;; 3) expected=2 ;; *) expected=$input ;; esac\n actual=$(./clamp "$input") || exit 2\n if [ "$actual" != "$expected" ]; then\n printf "clamp %s returned %s, expected %s\\n" "$input" "$actual" "$expected" | tee "$MENTAT_ARTIFACTS_DIR/counterexample.txt"\n exit 1\n fi\ndone\n');
  await writeFile(join(repo, 'clamp'), '#!/bin/sh\nset -eu\nif [ "$1" -lt 0 ]; then\n printf "%s\\n" -1\nelif [ "$1" -gt 2 ]; then\n printf "%s\\n" 2\nelse\n printf "%s\\n" "$1"\nfi\n');
  await chmod(join(repo, 'clamp'), 0o755);
  await writeFile(join(repo, 'README.md'), '# Clamp demonstration\n\nThe clamp command should map integer inputs into [0,2]. Negative inputs currently return -1. Ask Codex to fix the implementation while preserving the approved checks. The formal model is separate from executable behavior evidence.\n');
  await git(repo, 'init', '--quiet'); await git(repo, 'add', '--all'); await git(repo, 'commit', '-m', 'Add reviewed clamp contract and buggy implementation');
  return repo;
}
