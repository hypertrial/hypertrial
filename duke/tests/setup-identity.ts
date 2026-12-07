import { existsSync, readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { inTreeMentat } from '../packages/server/src/bridge';

// Without the in-tree Mentat build (hosted CI), tests take the release path: a fixed identity carrying the real Codex pin.
if (!existsSync(inTreeMentat) && process.env.DUKE_MENTAT_IDENTITY === undefined) {
  const runtime = readFileSync(fileURLToPath(new URL('../../src/mentat/autonomy_runtime.py', import.meta.url)), 'utf8');
  const codex = /^CODEX_VERSION = "([^"]+)"$/m.exec(runtime)?.[1];
  if (!codex) throw new Error('CODEX_VERSION not found in src/mentat/autonomy_runtime.py');
  process.env.DUKE_MENTAT_IDENTITY = JSON.stringify({ version: '0.0.0-test', packageDigest: 'a'.repeat(64), codex });
}
