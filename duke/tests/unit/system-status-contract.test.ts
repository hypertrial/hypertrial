import { describe, expect, it } from 'vitest';
import { setApiKeyParamsSchema, validateBridgeResult } from '../../packages/contracts/src/index.js';

const status = {
  core: { version: '0.1.3.dev0', packageDigest: 'a'.repeat(64) },
  runner: { state: 'running', mounts: 'mounted', versions: {}, detail: 'Runner is running.', next: 'none' },
  apiKey: { set: false, last4: null },
  claude: { ready: false, detail: 'No Claude API key: add one in Settings', models: [{ id: 'claude-haiku-5-5', label: 'Haiku 5.5' }] },
};

describe('system.status contract', () => {
  it('accepts a set API key with its last four characters', () => {
    expect(validateBridgeResult('system.status', { ...status, apiKey: { set: true, last4: '0001' } }).apiKey).toEqual({ set: true, last4: '0001' });
  });
  it('rejects an unset API key that reports last four characters', () => {
    expect(() => validateBridgeResult('system.status', { ...status, apiKey: { set: false, last4: '0001' } })).toThrow();
  });
  it('accepts an API key whose Keychain could not be read, with the reason', () => {
    const apiKey = { set: false, last4: null, error: 'Hypertrial could not read the macOS Keychain.' };
    expect(validateBridgeResult('system.status', { ...status, apiKey }).apiKey).toEqual(apiKey);
  });
  it('rejects an API key with an empty or unknown error field', () => {
    expect(() => validateBridgeResult('system.status', { ...status, apiKey: { set: false, last4: null, error: '' } })).toThrow();
    expect(() => validateBridgeResult('system.status', { ...status, apiKey: { set: false, last4: null, detail: 'locked' } })).toThrow();
  });
  it('rejects a status without the API key, the Claude readiness or the runner', () => {
    const { apiKey: _apiKey, ...withoutApiKey } = status;
    const { claude: _claude, ...withoutClaude } = status;
    const { runner: _runner, ...withoutRunner } = status;
    expect(() => validateBridgeResult('system.status', withoutApiKey)).toThrow();
    expect(() => validateBridgeResult('system.status', withoutClaude)).toThrow();
    expect(() => validateBridgeResult('system.status', withoutRunner)).toThrow();
  });
  it('accepts the Claude readiness and rejects a field Hypertrial does not report in it', () => {
    expect(validateBridgeResult('system.status', { ...status, claude: { ...status.claude, ready: true, detail: 'Claude API key is set' } }).claude.ready).toBe(true);
    expect(() => validateBridgeResult('system.status', { ...status, claude: { ...status.claude, signedIn: true } })).toThrow();
    expect(() => validateBridgeResult('system.status', { ...status, claude: { ...status.claude, models: [{ id: 'claude-haiku-5-5' }] } })).toThrow();
  });
  it('accepts a runner whose VM resources Hypertrial could not read, so recreate guidance still shows', () => {
    const drifted = { ...status.runner, state: 'drift', next: 'recreate_runner', resources: { cpu: 4 } };
    expect(validateBridgeResult('system.status', { ...status, runner: drifted }).runner.next).toBe('recreate_runner');
  });
  it('rejects a runner state Hypertrial does not report', () => {
    expect(() => validateBridgeResult('system.status', { ...status, runner: { ...status.runner, state: 'booting' } })).toThrow();
  });
});

describe('settings and operation results', () => {
  it('accepts only an Anthropic key in the settings request', () => {
    expect(setApiKeyParamsSchema.safeParse({ key: `sk-ant-${'a'.repeat(20)}` }).success).toBe(true);
    expect(setApiKeyParamsSchema.safeParse({ key: `sk-${'a'.repeat(40)}` }).success).toBe(false);
  });
  it('accepts the API key results and rejects a set key without its last four characters', () => {
    expect(validateBridgeResult('settings.setApiKey', { set: true, last4: 'ab12' })).toEqual({ set: true, last4: 'ab12' });
    expect(validateBridgeResult('settings.clearApiKey', { set: false, last4: null })).toEqual({ set: false, last4: null });
    expect(() => validateBridgeResult('settings.setApiKey', { set: true })).toThrow();
  });
  it('accepts an operation receipt with a known status and rejects an unknown one', () => {
    expect(validateBridgeResult('operation.get', { operationId: 'op', kind: 'runner.start', status: 'running' }).status).toBe('running');
    expect(() => validateBridgeResult('operation.get', { operationId: 'op', status: 'paused' })).toThrow();
  });
});
