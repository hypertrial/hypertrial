import { execFileSync, spawn } from 'node:child_process';
import { chmodSync, mkdirSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { loadConfig } from '../packages/server/src/config.js';
import { awaitNonce, openUrl } from '../packages/server/src/launch.js';

// Dev runs the server from the monorepo HEAD, with its own private root under duke/.dev (gitignored).
const duke = fileURLToPath(new URL('..', import.meta.url));
const root = join(duke, '.dev'), configPath = join(root, 'config.json');
const pairSha = execFileSync('git', ['rev-parse', 'HEAD'], { cwd: duke, encoding: 'utf8' }).trim();
mkdirSync(root, { recursive: true, mode: 0o700 });
chmodSync(root, 0o700);
writeFileSync(configPath, `${JSON.stringify({ schemaVersion: 1, pairSha, port: 4310 })}\n`, { mode: 0o600 });
chmodSync(configPath, 0o600);
const config = loadConfig(configPath);

const pnpm = process.platform === 'win32' ? 'pnpm.cmd' : 'pnpm';
const children = [
  spawn(pnpm, ['--filter', '@hypertrial/web', 'dev'], { cwd: duke, stdio: 'inherit' }),
  spawn(pnpm, ['exec', 'tsx', 'watch', 'packages/server/src/main.ts', configPath], { cwd: duke, stdio: 'inherit' }),
];
let stopped = false;
function stop(code = 0) { if (stopped) return; stopped = true; for (const child of children) child.kill('SIGTERM'); process.exitCode = code; }
for (const child of children) { child.on('error', error => { console.error(error.message); stop(1); }); child.on('exit', code => stop(code ?? 1)); }
process.on('SIGINT', () => stop()); process.on('SIGTERM', () => stop());

// The page is served by vite, so the link opens on vite's origin; vite proxies /api to the server.
awaitNonce(config, 30_000)
  .then(reply => openUrl(`http://127.0.0.1:5173/launch#n=${reply.nonce}`))
  .catch(error => { console.error(error.message); stop(1); });
