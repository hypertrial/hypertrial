#!/usr/bin/env node
import { execFileSync } from 'node:child_process';
import { readFileSync, writeFileSync } from 'node:fs';
import { dirname, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

// Pins the Mentat build that Cockpit will start. Run it with the paired Mentat binary, then commit mentat-pair.json.
const root = resolve(dirname(fileURLToPath(import.meta.url)), '..');
const pinFile = resolve(root, 'mentat-pair.json');

// Tests and smoke pair with this identity in memory, so they never write mentat-pair.json.
export function mentatIdentity(bin = process.env.MENTAT_BIN || 'mentat') {
  const identity = JSON.parse(execFileSync(bin, ['--version', '--json'], { encoding: 'utf8', stdio: ['ignore', 'pipe', 'pipe'] }));
  const pin = { version: identity.version, packageDigest: identity.packageDigest, codex: identity.codex };
  if (typeof pin.version !== 'string' || !pin.version || !/^[a-f0-9]{64}$/.test(pin.packageDigest ?? '') || !/^\d+\.\d+\.\d+$/.test(pin.codex ?? '')) throw new Error('Mentat did not report a version, a SHA-256 packageDigest and a Codex version.');
  return pin;
}

// Fails when the committed pin is not the MENTAT_BIN build, or when the PR body does not name the pinned digest.
function check(args) {
  const flag = args.indexOf('--pr-body'), prBody = flag >= 0 ? args[flag + 1] : undefined;
  if (flag >= 0 && !prBody) throw new Error('--pr-body needs a file.');
  if (!process.env.MENTAT_BIN) throw new Error('--check needs MENTAT_BIN set to the Mentat build to check against.');
  const build = mentatIdentity();
  const pin = JSON.parse(readFileSync(pinFile, 'utf8'));
  if (pin.version !== build.version || pin.packageDigest !== build.packageDigest || pin.codex !== build.codex) throw new Error(`mentat-pair.json pins Mentat ${pin.version} ${pin.packageDigest} with Codex ${pin.codex}, but MENTAT_BIN is Mentat ${build.version} ${build.packageDigest} with Codex ${build.codex}. Re-pin once with MENTAT_BIN=<build> node scripts/pair-mentat.mjs.`);
  if (prBody !== undefined && !readFileSync(prBody, 'utf8').includes(pin.packageDigest)) throw new Error(`${prBody} does not name the pinned packageDigest ${pin.packageDigest}.`);
  console.log(`mentat-pair.json pins Mentat ${pin.version} ${pin.packageDigest}, matching MENTAT_BIN.`);
}

if (import.meta.main) {
  try {
    const args = process.argv.slice(2);
    if (args.length && !args.includes('--check')) throw new Error('Usage: node scripts/pair-mentat.mjs [--check [--pr-body <file>]]');
    if (args.includes('--check')) check(args);
    else {
      const pin = mentatIdentity();
      writeFileSync(pinFile, `${JSON.stringify(pin, null, 2)}\n`);
      console.log(`Pinned Mentat ${pin.version} ${pin.packageDigest} in mentat-pair.json`);
    }
  } catch (error) {
    console.error(`pair-mentat: ${error.message}`);
    process.exitCode = 1;
  }
}
