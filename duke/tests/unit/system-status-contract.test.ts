import { describe, expect, it } from 'vitest';
import { validateBridgeResult } from '../../packages/contracts/src/index.js';

const status = {
  mentat: { version: '0.1.3.dev0', packageDigest: 'a'.repeat(64), codex: '0.174.0' },
  codex: { required: '0.174.0', found: '0.174.0', login: 'chatgpt', ready: true, detail: 'Codex is ready.', next: 'none' },
  runner: { state: 'running', mounts: 'mounted', versions: {}, detail: 'Runner is running.', next: 'none' },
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
});
