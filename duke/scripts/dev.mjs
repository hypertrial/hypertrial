import { spawn } from 'node:child_process';
const pnpm = process.platform === 'win32' ? 'pnpm.cmd' : 'pnpm';
const children = [
  spawn(pnpm, ['--filter', '@hypertrial/web', 'dev'], { stdio: 'inherit' }),
  spawn(pnpm, ['exec', 'tsx', 'watch', 'packages/server/src/index.ts'], { stdio: 'inherit', env: { ...process.env, COCKPIT_ORIGIN: 'http://127.0.0.1:5173' } }),
];
let stopped = false;
function stop(code = 0) { if (stopped) return; stopped = true; for (const child of children) child.kill('SIGTERM'); process.exitCode = code; }
for (const child of children) { child.on('error', error => { console.error(error.message); stop(1); }); child.on('exit', code => stop(code ?? 1)); }
process.on('SIGINT', () => stop()); process.on('SIGTERM', () => stop());
