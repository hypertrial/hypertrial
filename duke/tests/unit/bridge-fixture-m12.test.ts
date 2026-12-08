import { createHash } from 'node:crypto';
import { readFileSync } from 'node:fs';
import { describe, expect, it } from 'vitest';
import { bridgeErrorSchema, claimsOperationParamsSchema, claimsRenderParamsSchema, claimsRenderResultSchema, claimsResultSchema, notionTokenStatusSchema, setNotionTokenParamsSchema, validateBridgeResult } from '../../packages/contracts/src/index.js';

const fixture = JSON.parse(readFileSync(new URL('../../../tests/fixtures/duke-bridge-v2.json', import.meta.url), 'utf8'));
const examples = fixture.examples;
const M12_METHODS = ['claims.render', 'claims.check', 'claims.publish', 'settings.setNotionToken', 'settings.clearNotionToken'];
const BASE = '9e0b5d7a1c3f2e4b8d6a0c9f7e1b3d52a8c4f6e1';
const TOKEN = `ntn_${'a'.repeat(20)}`;

describe('M12 bridge fixture', () => {
  it('lists the M12 methods once each', () => {
    expect(fixture.methods).toEqual(expect.arrayContaining(M12_METHODS));
    expect(new Set(fixture.methods).size).toBe(fixture.methods.length);
  });
  it('validates the render request and result, whose digest is the sha256 of the markdown', () => {
    expect(() => claimsRenderParamsSchema.parse(examples.claimsRenderRequest.params)).not.toThrow();
    expect(() => validateBridgeResult('claims.render', examples.claimsRenderResult)).not.toThrow();
    expect(createHash('sha256').update(examples.claimsRenderResult.markdown).digest('hex')).toBe(examples.claimsRenderResult.digest);
  });
  it('validates the check request and its start result for check and publish', () => {
    expect(() => claimsOperationParamsSchema.parse(examples.claimsCheckRequest.params)).not.toThrow();
    expect(() => validateBridgeResult('claims.check', { operationId: examples.claimsCheckRequest.params.operationId })).not.toThrow();
    expect(() => validateBridgeResult('claims.publish', { operationId: examples.claimsCheckRequest.params.operationId })).not.toThrow();
  });
  it('validates the stale, in-sync and local-stale claims results', () => {
    expect(() => claimsResultSchema.parse(examples.claimsResultStale)).not.toThrow();
    expect(() => claimsResultSchema.parse(examples.claimsResultInSync)).not.toThrow();
    expect(() => claimsResultSchema.parse(examples.claimsResultLocalStale)).not.toThrow();
  });
  it('validates the token set and clear results', () => {
    expect(() => validateBridgeResult('settings.setNotionToken', examples.notionTokenSet)).not.toThrow();
    expect(() => validateBridgeResult('settings.clearNotionToken', examples.notionTokenCleared)).not.toThrow();
  });
  it('validates the Notion token in system.status', () => {
    expect(() => notionTokenStatusSchema.parse(examples.systemStatusWithNotionToken.notionToken)).not.toThrow();
  });
  it('validates the claims and token error examples', () => {
    expect(() => bridgeErrorSchema.parse(examples.claimsTokenUnsetError.error)).not.toThrow();
    expect(() => bridgeErrorSchema.parse(examples.notionTokenInvalidError.error)).not.toThrow();
  });
});

describe('M12 bridge strictness', () => {
  it('refuses claims params with an extra field or a base that is not a full commit ID', () => {
    const params = examples.claimsCheckRequest.params;
    expect(claimsOperationParamsSchema.safeParse({ ...params, extra: 1 }).success).toBe(false);
    expect(claimsOperationParamsSchema.safeParse({ ...params, base: 'a'.repeat(64) }).success).toBe(true);
    for (const base of [BASE.slice(0, 39), BASE.toUpperCase(), `${BASE}0`, 'HEAD']) {
      expect(claimsOperationParamsSchema.safeParse({ ...params, base }).success).toBe(false);
    }
  });
  it('refuses a Notion page that is empty or longer than 2048 characters', () => {
    const params = examples.claimsCheckRequest.params;
    expect(claimsOperationParamsSchema.safeParse({ ...params, notion: '' }).success).toBe(false);
    expect(claimsOperationParamsSchema.safeParse({ ...params, notion: 'x'.repeat(2049) }).success).toBe(false);
    expect(claimsOperationParamsSchema.safeParse({ ...params, notion: 'x'.repeat(2048) }).success).toBe(true);
  });
  it('refuses render params with a relative repo or an extra field', () => {
    const params = examples.claimsRenderRequest.params;
    expect(claimsRenderParamsSchema.safeParse({ ...params, repo: 'application' }).success).toBe(false);
    expect(claimsRenderParamsSchema.safeParse({ ...params, notion: examples.claimsCheckRequest.params.notion }).success).toBe(false);
  });
  it('refuses a render result with a non-boolean inSync, a malformed digest or an extra field', () => {
    const result = examples.claimsRenderResult;
    expect(claimsRenderResultSchema.safeParse({ ...result, inSync: 'yes' }).success).toBe(false);
    expect(claimsRenderResultSchema.safeParse({ ...result, digest: 'abc' }).success).toBe(false);
    expect(claimsRenderResultSchema.safeParse({ ...result, extra: true }).success).toBe(false);
  });
  it('refuses a claims result whose Notion state does not match its local state', () => {
    const { pageId } = examples.claimsResultStale;
    expect(claimsResultSchema.safeParse({ local: 'violation', notion: 'violation', pageId, detail: 'x' }).success).toBe(false);
    expect(claimsResultSchema.safeParse({ local: 'pass', notion: null, pageId, detail: 'x' }).success).toBe(false);
    expect(claimsResultSchema.safeParse({ local: 'violation', notion: null, pageId, detail: 'x' }).success).toBe(true);
  });
  it('refuses a claims result with a page ID that is not a UUID, or an extra field', () => {
    expect(claimsResultSchema.safeParse({ ...examples.claimsResultStale, pageId: 'not-a-page' }).success).toBe(false);
    expect(claimsResultSchema.safeParse({ ...examples.claimsResultStale, markdown: '# Claims' }).success).toBe(false);
  });
  it('accepts only ntn_ or secret_ tokens of 20 to 200 characters in the set params', () => {
    expect(setNotionTokenParamsSchema.safeParse({ token: TOKEN }).success).toBe(true);
    expect(setNotionTokenParamsSchema.safeParse({ token: `secret_${'B'.repeat(200)}` }).success).toBe(true);
    expect(setNotionTokenParamsSchema.safeParse({ token: `ntn_${'a'.repeat(19)}` }).success).toBe(false);
    expect(setNotionTokenParamsSchema.safeParse({ token: `ntn_${'a'.repeat(201)}` }).success).toBe(false);
    expect(setNotionTokenParamsSchema.safeParse({ token: `sk-${'a'.repeat(20)}` }).success).toBe(false);
    expect(setNotionTokenParamsSchema.safeParse({ token: `ntn-${'a'.repeat(20)}` }).success).toBe(false);
    expect(setNotionTokenParamsSchema.safeParse({ token: TOKEN, last4: 'aaaa' }).success).toBe(false);
  });
  it('refuses a token result that echoes the token, and a status with a stray error field', () => {
    expect(() => validateBridgeResult('settings.setNotionToken', { ...examples.notionTokenSet, token: TOKEN })).toThrow();
    expect(notionTokenStatusSchema.safeParse({ set: true, last4: 'Q7vX', error: 'locked' }).success).toBe(false);
    expect(notionTokenStatusSchema.safeParse({ set: false, last4: 'Q7vX' }).success).toBe(false);
  });
});
