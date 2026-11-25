import { afterEach, describe, expect, it, vi } from 'vitest';
import { chmodSync, existsSync, linkSync, mkdtempSync, rmSync, symlinkSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { spawn } from 'node:child_process';
import { createServer } from 'node:http';
import { once } from 'node:events';
import { createApp } from '../src/index';
import { CodexClient } from '../src/codex';

const dirs: string[] = [];
afterEach(() => {
  vi.restoreAllMocks();
  for (const dir of dirs.splice(0)) rmSync(dir, { recursive: true, force: true });
});
function setup(mentatSessionFile?: string) {
  const dataDir = mkdtempSync(join(tmpdir(), 'cockpit-monitor-')); dirs.push(dataDir);
  vi.spyOn(CodexClient, 'inspect').mockResolvedValue({ models: [], authenticated: false, sandboxSupported: false, version: 'test', detail: 'unavailable' });
  const server = createApp({ dataDir, origin: 'http://127.0.0.1:4310', host: '127.0.0.1:4310', mentatBin: '/missing/mentat', mentatSessionFile, launchToken: 'test-launch-token' });
  const req = (path: string, init: RequestInit = {}) => server.app.request(path, { ...init, headers: { host: '127.0.0.1:4310', ...init.headers } });
  return { server, req };
}
async function login(req: ReturnType<typeof setup>['req']) {
  const response = await req('/api/v1/session', { method: 'POST', headers: { origin: 'http://127.0.0.1:4310', 'content-type': 'application/json' }, body: JSON.stringify({ token: 'test-launch-token' }) });
  expect(response.status).toBe(200);
  return response.headers.get('set-cookie')!.split(';')[0];
}

describe('Mentat session monitoring API', () => {
  it('requires authentication for session and resource reads and reports an unconfigured monitor', async () => {
    const { server, req } = setup();
    try {
      for (const path of ['/api/v1/mentat-session', '/api/v1/mentat-session/jobs?snapshot=x&offset=0']) {
        expect((await req(path)).status).toBe(401);
      }
      const cookie = await login(req);
      const response = await req('/api/v1/mentat-session', { headers: { cookie } });
      expect(response.status).toBe(200);
      expect(response.headers.get('cache-control')).toBe('no-store');
      expect(await response.json()).toMatchObject({ status: 'not-configured', detail: expect.any(String) });
      const state = await (await req('/api/v1/state', { headers: { cookie } })).json() as { mentatSessionMonitoring?: boolean };
      expect(state.mentatSessionMonitoring).not.toBe(true);
    } finally { server.close(); }
  });
  it('fails closed for missing, non-private, linked, and indirect connection files', async () => {
    const parent = mkdtempSync(join('/private/tmp', 'cockpit-rendezvous-')); dirs.push(parent);
    const privateDir = join(parent, 'private');
    const { mkdirSync } = await import('node:fs');
    mkdirSync(privateDir, { mode: 0o700 });
    const file = join(privateDir, 'connection.json');
    writeFileSync(file, JSON.stringify({ api_version: 1, base_url: 'http://127.0.0.1:1', capability: 'PRIVATE_CAPABILITY_SENTINEL', server_id: 'server', session_id: 'session' }), { mode: 0o600 });
    const hardlink = join(privateDir, 'hardlink'); linkSync(file, hardlink);
    const symlink = join(privateDir, 'symlink'); symlinkSync(file, symlink);
    const aliasDir = join(parent, 'alias'); symlinkSync(privateDir, aliasDir);
    for (const path of [join(privateDir, 'missing'), file, hardlink, symlink, join(aliasDir, 'connection.json')]) {
      const { server, req } = setup(path);
      try {
        const cookie = await login(req);
        const response = await req('/api/v1/mentat-session', { headers: { cookie } });
        const result = await response.text();
        expect(response.status).toBe(200);
        expect(JSON.parse(result)).toMatchObject({ status: 'unavailable', detail: expect.any(String) });
        expect(result).not.toContain('PRIVATE_CAPABILITY_SENTINEL');
        expect(result).not.toContain(parent);
      } finally { server.close(); }
    }
    rmSync(hardlink);
    chmodSync(file, 0o644);
    const { server, req } = setup(file);
    try {
      const cookie = await login(req);
      expect(await (await req('/api/v1/mentat-session', { headers: { cookie } })).json()).toMatchObject({ status: 'unavailable' });
    } finally { server.close(); }
  });

  it('rejects malformed credentials and nonlocal endpoints before making a request', async () => {
    let requests = 0;
    const upstream = createServer((_req, res) => { requests++; res.end('{}'); });
    upstream.listen(0, '127.0.0.1'); await once(upstream, 'listening');
    const address = upstream.address(); if (!address || typeof address === 'string') throw new Error('missing address');
    const root = mkdtempSync(join('/private/tmp', 'cockpit-bad-rendezvous-')); dirs.push(root);
    const file = join(root, 'connection.json');
    const good = { api_version: 1, base_url: `http://127.0.0.1:${address.port}`, capability: 'A'.repeat(43), server_id: 'server', session_id: 'session' };
    const cases = [
      { ...good, capability: 'short' },
      { ...good, capability: 'A'.repeat(42) + '\n' },
      { ...good, base_url: `http://localhost:${address.port}` },
      { ...good, base_url: `http://127.0.0.1:${address.port}/redirect` },
      { ...good, base_url: `http://user@127.0.0.1:${address.port}` },
    ];
    const { server, req } = setup(file);
    try {
      const cookie = await login(req);
      for (const value of cases) {
        writeFileSync(file, JSON.stringify(value), { mode: 0o600 });
        const response = await req('/api/v1/mentat-session', { headers: { cookie } });
        expect(await response.json()).toMatchObject({ status: 'unavailable' });
      }
      expect(requests).toBe(0);
    } finally { server.close(); await new Promise<void>(resolve => upstream.close(() => resolve())); }
  });

  it('does not follow redirects or expose malformed and oversized upstream responses', async () => {
    let requests = 0; let mode = 'redirect';
    const upstream = createServer((_req, res) => {
      requests++;
      if (mode === 'redirect') { res.writeHead(302, { location: '/redirect-target' }); res.end('{}'); }
      else if (mode === 'malformed') res.end('{');
      else res.end('x'.repeat(262145));
    });
    upstream.listen(0, '127.0.0.1'); await once(upstream, 'listening');
    const address = upstream.address(); if (!address || typeof address === 'string') throw new Error('missing address');
    const root = mkdtempSync(join('/private/tmp', 'cockpit-bad-response-')); dirs.push(root);
    const file = join(root, 'connection.json');
    writeFileSync(file, JSON.stringify({ api_version: 1, base_url: `http://127.0.0.1:${address.port}`, capability: 'A'.repeat(43), server_id: 'server', session_id: 'session' }), { mode: 0o600 });
    const { server, req } = setup(file);
    try {
      const cookie = await login(req);
      for (mode of ['redirect', 'malformed', 'oversized']) {
        const response = await req('/api/v1/mentat-session', { headers: { cookie } });
        expect(await response.json()).toMatchObject({ status: 'unavailable' });
      }
      expect(requests).toBe(3);
    } finally { server.close(); await new Promise<void>(resolve => upstream.close(() => resolve())); }
  });

  const python = '/Volumes/Mac SSD/hypertrial/mentat-cockpit-qualification/dist/mentat-qualification/d7931bfa425163f78f3541dedb9430318799251d/venv/bin/python';
  it.skipIf(!existsSync(python))('pages a real saved-session adapter and resets after eviction', async () => {
    const root = mkdtempSync(join('/private/tmp', 'cockpit-real-monitor-')); dirs.push(root);
    const file = join(root, 'private', 'connection.json');
    const fixture = `
import pathlib, subprocess, sys, time
from mentat.autonomy_state import Store
from mentat.autonomy_projection import project
from mentat.autonomy_integration import create_adapter
root = pathlib.Path(sys.argv[1]); repo = root / 'repo'; repo.mkdir()
def git(*args): return subprocess.check_output(['git', '-C', str(repo), *args], text=True).strip()
git('init', '-q'); git('config', 'user.name', 'Test'); git('config', 'user.email', 'test@example.com')
(repo / 'source').write_text('fixture'); git('add', '.'); git('commit', '-qm', 'initial')
head = git('rev-parse', 'HEAD'); store = Store(root / 'state.sqlite')
session = store.new_session(str(repo), head, head, {}, 1, 1000)
store.put_record(session, 'claim', {'id': 'claim', 'statement': 'public', 'prompt': 'PRIVATE_PROMPT_SENTINEL'})
for i in range(26): store.enqueue_job(session, 'scl', 'explorer', str(i), str(i), {'prompt': 'PRIVATE_JOB_SENTINEL'})
private = root / 'private'; private.mkdir(mode=0o700)
adapter = create_adapter(store=store, repo=repo, session_id=lambda: session, project=lambda raw, timeout: project(raw, store_path=store.path, timeout=timeout), connection_file=private / 'connection.json')
adapter.start()
try:
    while True: time.sleep(1)
finally: adapter.close()
`;
    const child = spawn(python, ['-c', fixture, root], { stdio: ['ignore', 'ignore', 'pipe'] });
    let stderr = ''; child.stderr.on('data', chunk => { stderr += chunk; });
    try {
      await vi.waitFor(() => { expect(child.exitCode, stderr).toBeNull(); expect(existsSync(file), stderr).toBe(true); }, { timeout: 10000, interval: 50 });
      const { server, req } = setup(file);
      try {
        const cookie = await login(req);
        const state = await (await req('/api/v1/state', { headers: { cookie } })).json() as { mentatSessionMonitoring?: boolean };
        expect(state.mentatSessionMonitoring).toBe(true);
        const response = await req('/api/v1/mentat-session', { headers: { cookie } });
        const raw = await response.text();
        expect(response.status).toBe(200);
        expect(raw).not.toContain('PRIVATE_'); expect(raw).not.toContain(root);
        const snapshot = JSON.parse(raw);
        expect(snapshot).toMatchObject({ status: 'available', snapshotId: expect.any(String), controller: 'unavailable', counts: { jobs: 26 } });
        const page = async (offset: number, snapshotId = snapshot.snapshotId) => req(`/api/v1/mentat-session/jobs?snapshot=${encodeURIComponent(snapshotId)}&offset=${offset}`, { headers: { cookie } });
        for (const invalid of ['-1', '01', '1.5', '9007199254740992']) expect((await req(`/api/v1/mentat-session/jobs?snapshot=${snapshot.snapshotId}&offset=${invalid}`, { headers: { cookie } })).status).toBe(400);
        expect((await req(`/api/v1/mentat-session/claims?snapshot=${snapshot.snapshotId}&offset=0`, { headers: { cookie } })).status).toBe(400);
        const first = await (await page(0)).json() as any;
        const second = await (await page(25)).json() as any;
        expect(first).toMatchObject({ snapshotId: snapshot.snapshotId, resource: 'jobs', offset: 0, total: 26, nextOffset: 25 });
        expect(first.items).toHaveLength(25);
        expect(second).toMatchObject({ snapshotId: snapshot.snapshotId, resource: 'jobs', offset: 25, total: 26, nextOffset: null });
        expect(second.items).toHaveLength(1);
        expect(new Set([...first.items, ...second.items].map((item: any) => item.id)).size).toBe(26);
        expect(JSON.stringify([first, second])).not.toContain('PRIVATE_');
        await new Promise(resolve => setTimeout(resolve, 600));
        expect((await req('/api/v1/mentat-session', { headers: { cookie } })).status).toBe(200);
        await new Promise(resolve => setTimeout(resolve, 600));
        expect((await req('/api/v1/mentat-session', { headers: { cookie } })).status).toBe(200);
        const expired = await page(25);
        expect(expired.status).toBe(409);
        expect(await expired.json()).toEqual({ error: 'Mentat snapshot expired or changed. Refresh the session.' });
      } finally { server.close(); }
    } finally {
      child.kill('SIGTERM');
      await new Promise<void>(resolve => child.exitCode !== null || child.signalCode !== null ? resolve() : child.once('exit', () => resolve()));
    }
  }, 30000);

});
