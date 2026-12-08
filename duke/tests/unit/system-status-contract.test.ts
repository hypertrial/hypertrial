import { describe, expect, it } from 'vitest';
import { validateBridgeResult } from '../../packages/contracts/src/index.js';

const status = {
  mentat: { version: '0.1.3.dev0', packageDigest: 'a'.repeat(64), codex: '0.174.0' },
  codex: { required: '0.174.0', found: '0.174.0', login: 'chatgpt', ready: true, detail: 'Codex is ready.', next: 'none' },
  runner: { state: 'running', mounts: 'mounted', versions: {}, detail: 'Runner is running.', next: 'none' },
  apiKey: { set: false, last4: null },
  notionToken: { set: false, last4: null },
  lean: { version: '4.35.0', imageId: null, next: 'build_lean_image' },
  queue: { length: 0 },
};

describe('system.status contract', () => {
  it('accepts the sign-in modes Mentat reports', () => {
    for (const login of ['chatgpt', 'api key', 'none']) {
      expect(validateBridgeResult('system.status', { ...status, codex: { ...status.codex, login } }).codex.login).toBe(login);
    }
  });
  it('rejects a boolean sign-in state', () => {
    expect(() => validateBridgeResult('system.status', { ...status, codex: { ...status.codex, login: true } })).toThrow();
  });
  it('accepts a set API key with its last four characters and the queue length', () => {
    const result = validateBridgeResult('system.status', { ...status, apiKey: { set: true, last4: '0001' }, queue: { length: 4 } });
    expect(result.apiKey).toEqual({ set: true, last4: '0001' });
    expect(result.queue).toEqual({ length: 4 });
  });
  it('rejects an unset API key that reports last four characters', () => {
    expect(() => validateBridgeResult('system.status', { ...status, apiKey: { set: false, last4: '0001' } })).toThrow();
  });
  it('accepts an API key whose Keychain could not be read, with the reason', () => {
    const apiKey = { set: false, last4: null, error: 'Mentat could not read the macOS Keychain.' };
    expect(validateBridgeResult('system.status', { ...status, apiKey }).apiKey).toEqual(apiKey);
  });
  it('rejects an API key with an empty or unknown error field', () => {
    expect(() => validateBridgeResult('system.status', { ...status, apiKey: { set: false, last4: null, error: '' } })).toThrow();
    expect(() => validateBridgeResult('system.status', { ...status, apiKey: { set: false, last4: null, detail: 'locked' } })).toThrow();
  });
  it('accepts a set Notion token with its last four characters', () => {
    const notionToken = { set: true, last4: 'Q7vX' };
    expect(validateBridgeResult('system.status', { ...status, notionToken }).notionToken).toEqual(notionToken);
  });
  it('rejects an unset Notion token that reports last four characters, or an error field', () => {
    expect(() => validateBridgeResult('system.status', { ...status, notionToken: { set: false, last4: 'Q7vX' } })).toThrow();
    expect(() => validateBridgeResult('system.status', { ...status, notionToken: { set: false, last4: null, error: 'locked' } })).toThrow();
  });
  it('rejects a status without the API key, the Notion token or the queue', () => {
    const { apiKey: _apiKey, ...withoutApiKey } = status;
    const { notionToken: _notionToken, ...withoutNotionToken } = status;
    const { queue: _queue, ...withoutQueue } = status;
    expect(() => validateBridgeResult('system.status', withoutApiKey)).toThrow();
    expect(() => validateBridgeResult('system.status', withoutNotionToken)).toThrow();
    expect(() => validateBridgeResult('system.status', withoutQueue)).toThrow();
  });
});
