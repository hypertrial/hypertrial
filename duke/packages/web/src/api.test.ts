import { afterEach, describe, expect, it, vi } from 'vitest';
import { bootstrap, post } from './api';

afterEach(() => { vi.unstubAllGlobals(); vi.restoreAllMocks(); });
describe('session bootstrap', () => {
  it('clears the launch token before exchanging it and sends CSRF on mutations', async () => {
    const history = { replaceState: vi.fn() };
    vi.stubGlobal('history', history);
    vi.stubGlobal('location', { hash: '#token=one-use', pathname: '/', search: '' });
    const fetchMock = vi.fn(async (_url: string, options: RequestInit) => {
      expect(history.replaceState).toHaveBeenCalledWith(null, '', '/');
      if (options.method === 'POST' && !String(_url).endsWith('/session')) expect(options.headers).toMatchObject({ 'X-CSRF-Token': 'csrf-value' });
      return { ok: true, status: 200, json: async () => ({ csrfToken: 'csrf-value' }) };
    });
    vi.stubGlobal('fetch', fetchMock);
    await bootstrap();
    await post('/projects', { path: '/repo' });
    expect(fetchMock).toHaveBeenCalledTimes(3);
    expect(fetchMock.mock.calls[0][0]).toBe('/api/v1/session');
    expect(fetchMock.mock.calls[0][1].body).toBe('{"token":"one-use"}');
  });
});
