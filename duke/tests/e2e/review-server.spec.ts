import { test, expect } from '@playwright/test';
import { createRequire } from 'node:module';
import { EventEmitter } from 'node:events';
import { mkdtempSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { createApp } from '../../packages/server/src/index';
import type { CoreBridge } from '../../packages/server/src/bridge';
import { auditId, casView, detail } from '../fixtures/audit';
import { project } from '../fixtures/ui';

const requireFromServer = createRequire(new URL('../../packages/server/package.json', import.meta.url));
const { serve } = requireFromServer('@hono/node-server') as typeof import('@hono/node-server');
const digest = '1'.repeat(64),
  changedDigest = '2'.repeat(64);

// Real HTTP, session, CSRF, routing and SQLite; only Hypertrial is doubled.
test('browser sees an idle edit and digest-bound progress survives the server reopening', async ({ page }) => {
  const dir = mkdtempSync(join(tmpdir(), 'duke-browser-review-'));
  class Core extends EventEmitter {
    calls: string[] = [];
    async call(method: string) {
      this.calls.push(method);
      if (method === 'audit.get') return detail({ status: 'drafting_cas', needsRecheck: true });
      if (method === 'cas.get') return casView();
      throw new Error(`Unexpected operation ${method}`);
    }
    async close() {}
  }
  const core = new Core();
  const instances: ReturnType<typeof createApp>[] = [];
  const servers: ReturnType<typeof serve>[] = [];
  async function start() {
    // Host validation uses the actual ephemeral port; update the same configuration object before accepting requests.
    const config = { dataDir: dir, coreBin: '/not-used', bridge: core as unknown as CoreBridge, origin: '', host: '' };
    const instance = createApp(config);
    instances.push(instance);
    instance.service.put('project', project.id, project);
    const server = serve({ fetch: instance.app.fetch, hostname: '127.0.0.1', port: 0 });
    servers.push(server);
    if (!server.listening) await new Promise<void>((resolve) => server.once('listening', resolve));
    const address = server.address();
    if (!address || typeof address === 'string') throw new Error('No TCP address');
    config.host = `127.0.0.1:${address.port}`;
    config.origin = `http://${config.host}`;
    // A JSON page gives fetch the server's origin without booting an unrelated built UI.
    await page.goto(`${config.origin}/api/v1/session`);
    const nonce = instance.sessions.issueNonce();
    const token = await page.evaluate(async (nonce) => {
      const response = await fetch('/api/v1/launch', {
        method: 'POST',
        headers: { 'content-type': 'application/json' },
        body: JSON.stringify({ nonce }),
      });
      return (await response.json()).csrfToken as string;
    }, nonce);
    return { instance, server, token };
  }
  try {
    let { instance, server, token } = await start();
    const read = async (suffix: string) =>
      page.evaluate(async (suffix) => {
        const response = await fetch(suffix);
        return { status: response.status, body: await response.json() };
      }, suffix);
    const audit = await read(`/api/v1/audits/${auditId}`);
    expect(audit.body).toMatchObject({ status: 'drafting_cas', needsRecheck: true });
    const url = `/api/v1/audits/${auditId}/review-progress?kind=cas&digest=${digest}`;
    const refused = await page.evaluate(
      async (url) =>
        (
          await fetch(url, {
            method: 'PATCH',
            headers: { 'content-type': 'application/json' },
            body: JSON.stringify({ selected: 'c1' }),
          })
        ).status,
      url
    );
    expect(refused).toBe(403);
    const saved = await page.evaluate(
      async ({ url, token }) => {
        const response = await fetch(url, {
          method: 'PATCH',
          headers: { 'content-type': 'application/json', 'x-csrf-token': token },
          body: JSON.stringify({ selected: 'c1', item: 'c1', reviewed: true }),
        });
        return { status: response.status, body: await response.json() };
      },
      { url, token }
    );
    expect(saved).toEqual({ status: 200, body: { selected: 'c1', reviewed: ['c1'] } });
    expect((await read(url.replace(digest, changedDigest))).body).toEqual({ selected: null, reviewed: [] });
    await instance.close();
    instances.pop();
    await new Promise<void>((resolve) => server.close(() => resolve()));
    servers.pop();
    ({ instance, server, token } = await start());
    expect((await read(url)).body).toEqual({ selected: 'c1', reviewed: ['c1'] });
    const invalid = await page.evaluate(
      async ({ url, token }) =>
        (
          await fetch(url, {
            method: 'PATCH',
            headers: { 'content-type': 'application/json', 'x-csrf-token': token },
            body: JSON.stringify({ item: 'c1' }),
          })
        ).status,
      { url, token }
    );
    expect(invalid).toBe(400);
    expect((await read(url)).body).toEqual({ selected: 'c1', reviewed: ['c1'] });
    expect(core.calls.every((method) => ['audit.get', 'cas.get'].includes(method))).toBe(true);
  } finally {
    for (const instance of instances) await instance.close();
    for (const server of servers) await new Promise<void>((resolve) => server.close(() => resolve()));
    rmSync(dir, { recursive: true, force: true });
  }
});
