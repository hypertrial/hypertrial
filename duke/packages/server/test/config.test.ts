import { afterEach, describe, expect, it } from 'vitest';
import { chmodSync, mkdirSync, mkdtempSync, rmSync, symlinkSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { defaultRoot, loadConfig } from '../src/config';

const PAIR = '0123456789abcdef0123456789abcdef01234567';
const good = { schemaVersion: 1, pairSha: PAIR, port: 4310 };
const directories: string[] = [];
afterEach(() => { for (const path of directories.splice(0)) rmSync(path, { recursive: true, force: true }); });

// A config root with config.json inside it, as the installer writes them.
function setup(content: string, { rootMode = 0o700, fileMode = 0o600 } = {}) {
  const root = mkdtempSync(join(tmpdir(), 'duke-config-'));
  directories.push(root);
  chmodSync(root, rootMode);
  const path = join(root, 'config.json');
  writeFileSync(path, content, { mode: fileMode });
  chmodSync(path, fileMode);
  return { root, path };
}

describe('loadConfig', () => {
  it('loads a valid config and derives every path from its root', () => {
    const { root, path } = setup(JSON.stringify(good));
    expect(loadConfig(path)).toMatchObject({
      pairSha: PAIR,
      port: 4310,
      mentatSessionFile: undefined,
      root,
      env: join(root, 'env', PAIR),
      dataDir: join(root, 'data'),
      socket: join(root, 'run', 'launch.sock'),
      log: join(root, 'logs', 'duke.log'),
      origin: 'http://127.0.0.1:4310',
      host: '127.0.0.1:4310',
    });
    expect(loadConfig(path).mentatBin).toMatch(/\.venv\/bin\/mentat$/);
    expect(loadConfig(path).webDist).toMatch(/packages\/web\/dist$/);
  });

  it('keeps an absolute mentatSessionFile', () => {
    const { path } = setup(JSON.stringify({ ...good, mentatSessionFile: '/tmp/session.json' }));
    expect(loadConfig(path).mentatSessionFile).toBe('/tmp/session.json');
  });

  it('defaults the root to Application Support under the home directory', () => {
    expect(defaultRoot('/Users/someone')).toBe('/Users/someone/Library/Application Support/Hypertrial');
  });

  it.each([
    ['a file mode of 0644', () => setup(JSON.stringify(good), { fileMode: 0o644 })],
    ['a root mode of 0755', () => setup(JSON.stringify(good), { rootMode: 0o755 })],
    ['an unknown key', () => setup(JSON.stringify({ ...good, extra: true }))],
    ['a missing schemaVersion', () => setup(JSON.stringify({ pairSha: PAIR, port: 4310 }))],
    ['schemaVersion 2', () => setup(JSON.stringify({ ...good, schemaVersion: 2 }))],
    ['an uppercase pairSha', () => setup(JSON.stringify({ ...good, pairSha: PAIR.toUpperCase() }))],
    ['a short pairSha', () => setup(JSON.stringify({ ...good, pairSha: PAIR.slice(1) }))],
    ['port 80', () => setup(JSON.stringify({ ...good, port: 80 }))],
    ['a non-integer port', () => setup(JSON.stringify({ ...good, port: 4310.5 }))],
    ['a string port', () => setup(JSON.stringify({ ...good, port: '4310' }))],
    ['a relative mentatSessionFile', () => setup(JSON.stringify({ ...good, mentatSessionFile: 'session.json' }))],
    ['invalid JSON', () => setup('{')],
    ['an array', () => setup('[]')],
  ])('refuses %s', (_name, build) => {
    expect(() => loadConfig(build().path)).toThrow();
  });

  it('refuses a config that is a symlink', () => {
    const { root, path } = setup(JSON.stringify(good));
    const real = join(root, 'real.json');
    rmSync(path);
    writeFileSync(real, JSON.stringify(good), { mode: 0o600 });
    symlinkSync(real, path);
    expect(() => loadConfig(path)).toThrow(/regular file/);
  });

  it('refuses a socket path over 103 bytes', () => {
    const root = join(mkdtempSync(join(tmpdir(), 'duke-config-')), 'x'.repeat(90));
    directories.push(join(root, '..'));
    mkdirSync(root, { mode: 0o700 });
    const path = join(root, 'config.json');
    writeFileSync(path, JSON.stringify(good), { mode: 0o600 });
    expect(() => loadConfig(path)).toThrow(/103 bytes/);
  });
});
