import { spawnSync } from 'node:child_process';
import { chmodSync, mkdirSync, mkdtempSync, readFileSync, realpathSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { afterEach, test } from 'vitest';
import assert from 'node:assert/strict';

// The launcher targets macOS (/usr/sbin/lsof, /usr/bin/open); the stubs replace those binaries.
const macOnly = process.platform === 'darwin' ? test : test.skip;

const dirs: string[] = [];
afterEach(() => { for (const dir of dirs.splice(0)) rmSync(dir, { recursive: true, force: true }); });

// Stubs log their arguments to STUB_LOG. The lsof stub reports LISTENERS for -t and CWD_<pid> for each PID's cwd.
const stubs: Record<string, string> = {
  lsof: `case " $* " in
  *" -t "*) for pid in $LISTENERS; do echo "$pid"; done ;;
  *) pid=; prev=; for arg in "$@"; do [ "$prev" = -p ] && pid=$arg; prev=$arg; done
     eval "cwd=\\$CWD_$pid"
     printf 'p%s\\nfcwd\\nn%s\\n' "$pid" "$cwd" ;;
esac`,
  open: '',
  curl: 'exit 0',
};

function fixture(strayProfilePort?: string) {
  const root = realpathSync(mkdtempSync(join(tmpdir(), 'open-cockpit-'))); dirs.push(root);
  const install = join(root, 'install');
  mkdirSync(join(install, 'cockpit'), { recursive: true });
  writeFileSync(join(install, 'Open Cockpit.command'), '#!/bin/sh\nexit 0\n', { mode: 0o755 });
  if (strayProfilePort) writeFileSync(join(install, 'profile.json'), JSON.stringify({ port: strayProfilePort }));
  const bin = join(root, 'bin'); mkdirSync(bin);
  for (const [name, body] of Object.entries(stubs)) {
    const path = join(bin, name);
    writeFileSync(path, `#!/bin/sh\necho "${name} $*" >> "$STUB_LOG"\n${body}\n`);
    chmodSync(path, 0o755);
  }
  const log = join(root, 'stub.log'); writeFileSync(log, '');
  return { install, bin, log, release: realpathSync(install) };
}

function launch(f: ReturnType<typeof fixture>, env: Record<string, string>) {
  return spawnSync('bash', [resolve('scripts/open-cockpit.sh')], {
    encoding: 'utf8',
    env: {
      PATH: process.env.PATH ?? '', STUB_LOG: f.log, COCKPIT_INSTALL_DIR: f.install,
      COCKPIT_LSOF: join(f.bin, 'lsof'), COCKPIT_OPEN: join(f.bin, 'open'), COCKPIT_CURL: join(f.bin, 'curl'),
      ...env,
    },
  });
}

macOnly('refuses to open a port held by a foreign listener', () => {
  const f = fixture();
  const result = launch(f, { LISTENERS: '111', CWD_111: '/elsewhere' });
  assert.equal(result.status, 1); assert.match(result.stderr, /already in use/);
  assert.doesNotMatch(readFileSync(f.log, 'utf8'), /^open /m);
});

macOnly('checks every listener PID and refuses when one is foreign', () => {
  const f = fixture();
  const result = launch(f, { LISTENERS: '111 222', CWD_111: f.release + '/cockpit', CWD_222: '/elsewhere' });
  assert.equal(result.status, 1); assert.match(result.stderr, /already in use/);
  const log = readFileSync(f.log, 'utf8');
  assert.match(log, /-p 222 /);
  assert.doesNotMatch(log, /^open /m);
});

macOnly('opens the installation when all listener PIDs belong to it', () => {
  const f = fixture();
  const cwd = f.release + '/cockpit';
  const result = launch(f, { LISTENERS: '111 222', CWD_111: cwd, CWD_222: cwd, COCKPIT_PORT: '4311' });
  assert.equal(result.status, 0, result.stderr);
  const log = readFileSync(f.log, 'utf8');
  assert.match(log, /-iTCP:4311 /);
  assert.match(log, /^open http:\/\/127\.0\.0\.1:4311$/m);
});

macOnly('defaults to port 4310 when COCKPIT_PORT is missing', () => {
  const f = fixture();
  const cwd = f.release + '/cockpit';
  const result = launch(f, { LISTENERS: '111', CWD_111: cwd });
  assert.equal(result.status, 0, result.stderr);
  const log = readFileSync(f.log, 'utf8');
  assert.match(log, /-iTCP:4310 /);
  assert.match(log, /^open http:\/\/127\.0\.0\.1:4310$/m);
});

macOnly('ignores a stray profile.json and uses COCKPIT_PORT', () => {
  const f = fixture('4312');
  const cwd = f.release + '/cockpit';
  const result = launch(f, { LISTENERS: '111', CWD_111: cwd, COCKPIT_PORT: '4311' });
  assert.equal(result.status, 0, result.stderr);
  assert.match(readFileSync(f.log, 'utf8'), /^open http:\/\/127\.0\.0\.1:4311$/m);
});

macOnly('rejects ports that are not TCP port numbers before using them', () => {
  for (const port of ['abc', '0', '99999', '123456789']) {
    const f = fixture();
    const result = launch(f, { COCKPIT_PORT: port });
    assert.equal(result.status, 1, port);
    assert.match(result.stderr, /Port must be a TCP port number/, port);
    assert.equal(readFileSync(f.log, 'utf8'), '', port);
  }
});

// No listener ever appears, so the readiness loop runs its 40 attempts (about 10 seconds) and gives up.
macOnly('reports a timeout when Cockpit never starts listening', () => {
  const f = fixture();
  const result = launch(f, { LISTENERS: '' });
  assert.equal(result.status, 1); assert.match(result.stderr, /did not become ready/);
  assert.match(readFileSync(f.log, 'utf8'), /^open -a Terminal /m);
}, 30000);
