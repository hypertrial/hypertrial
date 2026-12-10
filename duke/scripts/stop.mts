import { join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { stopDuke } from '../packages/server/src/launch.js';

// `make duke-stop` (repository root) or `make stop` (duke/): shuts down the Duke running for DUKE_ROOT (default duke/.dev).
const duke = fileURLToPath(new URL('..', import.meta.url));
const root = resolve(process.env.DUKE_ROOT || join(duke, '.dev'));
await stopDuke(join(root, 'run', 'launch.sock')).then(
  stopped => console.log(stopped ? 'Duke stopped.' : 'Duke was not running.'),
  error => { console.error((error as Error).message); process.exitCode = 1; },
);
