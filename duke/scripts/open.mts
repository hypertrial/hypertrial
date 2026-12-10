import { execFileSync, spawn } from 'node:child_process';
import { chmodSync, closeSync, existsSync, mkdirSync, openSync, readdirSync, readFileSync, writeFileSync } from 'node:fs';
import { join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { isPort } from '../packages/server/src/config.js';
import { launch, openUrl } from '../packages/server/src/launch.js';

// `make duke` (repository root) or `make open` (duke/): starts Duke from this checkout if it is not running,
// then opens the browser signed in. DUKE_ROOT picks another private folder; its data/assurance is the Mentat state.
function fail(message: string): never { console.error(message); process.exit(1); }

const duke = fileURLToPath(new URL('..', import.meta.url));
const root = resolve(process.env.DUKE_ROOT || join(duke, '.dev')), configPath = join(root, 'config.json');
// Never take over a folder that is not a Duke root: its mode and config would be rewritten.
if (existsSync(root) && !existsSync(configPath) && readdirSync(root).length) fail(`${root} is not empty and is not a Duke folder. Choose a new or empty DUKE_ROOT.`);

let savedPort: unknown;
if (existsSync(configPath)) {
  try { savedPort = (JSON.parse(readFileSync(configPath, 'utf8')) as { port?: unknown } | null)?.port; } catch { fail(`${configPath} is not valid JSON. Fix or delete it.`); }
}
// A folder keeps its port, so a second folder can run beside the first. PORT applies to a new folder.
const port = isPort(savedPort) ? savedPort : Number(process.env.PORT || 4310);
if (!isPort(port)) fail(`PORT must be an integer from 1024 to 65535 (got ${process.env.PORT}).`);

const pairSha = execFileSync('git', ['rev-parse', 'HEAD'], { cwd: duke, encoding: 'utf8' }).trim();
for (const dir of [root, join(root, 'logs')]) { mkdirSync(dir, { recursive: true, mode: 0o700 }); chmodSync(dir, 0o700); }
writeFileSync(configPath, `${JSON.stringify({ schemaVersion: 1, pairSha, port })}\n`, { mode: 0o600 });
chmodSync(configPath, 0o600);

await launch({
  configPath,
  open: openUrl,
  alert: message => console.error(message),
  // Detached so Duke outlives make; `make duke-stop` ends it. The same small environment as the installed app,
  // with the full PATH so Codex and Docker are found. Output goes to the folder's log.
  spawnServer: config => {
    const log = openSync(config.log, 'a', 0o600);
    try {
      const env = { PATH: process.env.PATH ?? '', HOME: process.env.HOME ?? '', TMPDIR: process.env.TMPDIR ?? '', LANG: 'en_US.UTF-8' };
      const child = spawn(process.execPath, ['--import', 'tsx', 'packages/server/src/main.ts', configPath], { cwd: duke, env, detached: true, stdio: ['ignore', log, log] });
      child.unref();
      return child;
    } finally {
      closeSync(log);
    }
  },
}).then(
  () => console.log(`Duke is open at http://127.0.0.1:${port} (data in ${root}).\nA running Duke keeps the code it started with: run make duke-stop, then make duke, to pick up changes.`),
  () => { process.exitCode = 1; },
);
