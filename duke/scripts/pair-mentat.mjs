#!/usr/bin/env node
import { execFileSync } from 'node:child_process';
import { writeFileSync } from 'node:fs';
import { dirname, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

// Pins the Mentat build that Cockpit will start. Run it with the paired Mentat binary, then commit mentat-pair.json.
const root = resolve(dirname(fileURLToPath(import.meta.url)), '..');
try {
  const bin = process.env.MENTAT_BIN || 'mentat';
  const identity = JSON.parse(execFileSync(bin, ['--version', '--json'], { encoding: 'utf8', stdio: ['ignore', 'pipe', 'pipe'] }));
  const pin = { version: identity.version, packageDigest: identity.packageDigest };
  if (typeof pin.version !== 'string' || !pin.version || !/^[a-f0-9]{64}$/.test(pin.packageDigest ?? '')) throw new Error('Mentat did not report a version and a SHA-256 packageDigest.');
  writeFileSync(resolve(root, 'mentat-pair.json'), `${JSON.stringify(pin, null, 2)}\n`);
  console.log(`Pinned Mentat ${pin.version} ${pin.packageDigest} in mentat-pair.json`);
} catch (error) {
  console.error(`pair-mentat: ${error.message}`);
  process.exitCode = 1;
}
