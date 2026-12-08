import { beforeEach, describe, expect, it, vi } from 'vitest';
import { timingSafeEqual } from 'node:crypto';
import { Sessions, secretEqual } from '../src/auth';

vi.mock('node:crypto', async (importOriginal) => {
 const actual = await importOriginal<typeof import('node:crypto')>();
 return { ...actual, timingSafeEqual: vi.fn(actual.timingSafeEqual) };
});

const SEC = 1000, HOUR = 3600 * SEC;
let now = 0;
const clock = () => now;
const at = (ms: number) => { now = ms; };

beforeEach(() => { now = 0; vi.mocked(timingSafeEqual).mockClear(); });

describe('nonces', () => {
 it('exchanges once', () => {
  const sessions = new Sessions(clock);
  const nonce = sessions.issueNonce();
  const session = sessions.exchange(nonce);
  expect(session?.id).toEqual(expect.any(String));
  expect(session?.csrf).toEqual(expect.any(String));
  expect(sessions.exchange(nonce)).toBeUndefined();
 });

 it('expires after 15 s', () => {
  const sessions = new Sessions(clock);
  const early = sessions.issueNonce(), late = sessions.issueNonce();
  at(14.9 * SEC);
  expect(sessions.exchange(early)).toBeDefined();
  at(15.1 * SEC);
  expect(sessions.exchange(late)).toBeUndefined();
 });

 it('rejects unknown and empty nonces', () => {
  const sessions = new Sessions(clock);
  sessions.issueNonce();
  expect(sessions.exchange('not-issued')).toBeUndefined();
  expect(sessions.exchange('')).toBeUndefined();
 });

 it('evicts the oldest once more than 8 are outstanding', () => {
  const sessions = new Sessions(clock);
  const first = sessions.issueNonce();
  for (let i = 0; i < 8; i++) sessions.issueNonce();
  expect(sessions.exchange(first)).toBeUndefined();
 });
});

describe('sessions', () => {
 it('renews on use', () => {
  const sessions = new Sessions(clock);
  const { id } = sessions.exchange(sessions.issueNonce())!;
  for (let i = 1; i <= 5; i++) {
   at(i * 6 * HOUR);
   expect(sessions.touch(id)).toBeDefined();
  }
  expect(now).toBe(30 * HOUR);
 });

 it('reports a cookie renewal at most once a minute', () => {
  const sessions = new Sessions(clock);
  const { id } = sessions.exchange(sessions.issueNonce())!;
  at(30 * SEC);
  expect(sessions.touch(id)?.renewCookie).toBe(false);
  at(61 * SEC);
  expect(sessions.touch(id)?.renewCookie).toBe(true);
  at(90 * SEC);
  expect(sessions.touch(id)?.renewCookie).toBe(false);
 });

 it('expires after 12 h idle', () => {
  const sessions = new Sessions(clock);
  const { id } = sessions.exchange(sessions.issueNonce())!;
  at(12 * HOUR);
  expect(sessions.touch(id)).toBeDefined();
  at(24 * HOUR + 1);
  expect(sessions.touch(id)).toBeUndefined();
 });

 it('rejects an unknown session id', () => {
  expect(new Sessions(clock).touch('missing')).toBeUndefined();
 });
});

describe('constant-time comparison', () => {
 it('compares CSRF tokens with timingSafeEqual', () => {
  const sessions = new Sessions(clock);
  const { id, csrf } = sessions.exchange(sessions.issueNonce())!;
  expect(sessions.touch(id)!.csrf).toBe(csrf);
  expect(secretEqual(csrf, csrf)).toBe(true);
  expect(secretEqual(csrf, csrf.slice(0, -1) + 'x')).toBe(false);
  expect(vi.mocked(timingSafeEqual)).toHaveBeenCalledTimes(2);
 });

 it('refuses missing and differently sized tokens without comparing bytes', () => {
  expect(secretEqual('abc', undefined)).toBe(false);
  expect(secretEqual('abc', '')).toBe(false);
  expect(secretEqual('abc', 'abcd')).toBe(false);
  expect(vi.mocked(timingSafeEqual)).not.toHaveBeenCalled();
 });
});
