import { afterEach, describe, expect, it, vi } from 'vitest';
import { bootstrap, getAudit, getRecord, post, reportHtmlHref, RequestError, revealAudit, runAudit, setLaunchNonce } from './api';

const json = (body: unknown, status = 200) => ({ ok: status < 400, status, json: async () => body });

afterEach(() => { vi.unstubAllGlobals(); vi.restoreAllMocks(); });
describe('session bootstrap', () => {
  it('posts the launch nonce once and sends CSRF on mutations', async () => {
    setLaunchNonce('nonce-value');
    const fetchMock = vi.fn(async (url: string, options: RequestInit) => {
      if (url.endsWith('/launch')) return json({ csrfToken: 'csrf-value' });
      return json({});
    });
    vi.stubGlobal('fetch', fetchMock);
    await bootstrap();
    await post('/projects', { path: '/repo' });
    expect(fetchMock).toHaveBeenCalledTimes(2);
    expect(fetchMock.mock.calls[0][0]).toBe('/api/v1/launch');
    expect(fetchMock.mock.calls[0][1]).toMatchObject({ method: 'POST', body: '{"nonce":"nonce-value"}' });
    expect(fetchMock.mock.calls[1][1].headers).toMatchObject({ 'X-CSRF-Token': 'csrf-value' });
  });

  it('falls back to the session check once a nonce is consumed', async () => {
    setLaunchNonce('used-once');
    const fetchMock = vi.fn(async (url: string) => url.endsWith('/launch') ? json({ error: 'expired' }, 401) : json({ csrfToken: 'csrf-value' }));
    vi.stubGlobal('fetch', fetchMock);
    await expect(bootstrap()).rejects.toMatchObject({ status: 401 });
    expect(fetchMock.mock.calls[0][0]).toBe('/api/v1/launch');
    await bootstrap();
    expect(fetchMock.mock.calls[1][0]).toBe('/api/v1/session');
    expect(fetchMock).toHaveBeenCalledTimes(2);
  });

  it('rejects an expired session with a RequestError', async () => {
    setLaunchNonce(null);
    vi.stubGlobal('fetch', vi.fn(async () => json({ error: 'Click Duke in the Dock to sign in.' }, 401)));
    const error = await bootstrap().catch(e => e);
    expect(error).toBeInstanceOf(RequestError);
    expect(error).toMatchObject({ status: 401, message: 'Click Duke in the Dock to sign in.' });
  });
});

describe('audit routes', () => {
  it('encodes each id and digest as one path segment', async () => {
    const fetchMock = vi.fn(async (_url: string, _options?: RequestInit) => json({}));
    vi.stubGlobal('fetch', fetchMock);
    await getAudit('audit/../x y');
    await getRecord('audit-1', '1'.repeat(64) + '?x');
    await runAudit('a#b');
    await revealAudit('a#b');
    expect(fetchMock.mock.calls.map(([url]) => url)).toEqual([
      '/api/v1/audits/audit%2F..%2Fx%20y',
      `/api/v1/audits/audit-1/records/${'1'.repeat(64)}%3Fx`,
      '/api/v1/audits/a%23b/run',
      '/api/v1/audits/a%23b/reveal',
    ]);
    expect(fetchMock.mock.calls[3][1]).toMatchObject({ method: 'POST' });
    expect(reportHtmlHref('a#b')).toBe('/api/v1/audits/a%23b/report.html');
  });
});
