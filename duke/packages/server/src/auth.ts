import { createHash, randomBytes, timingSafeEqual } from 'node:crypto';

const NONCE_MS = 15_000, IDLE_MS = 12 * 60 * 60 * 1000, RENEW_MS = 60_000, MAX_NONCES = 8;

export interface Session { id: string; csrf: string; expires: number; cookieSetAt: number }

const secret = () => randomBytes(32).toString('base64url');
const digest = (value: string) => createHash('sha256').update(value).digest('base64url');

// timingSafeEqual throws on unequal lengths, so the length check comes first.
export function secretEqual(expected: string, given: string | undefined): boolean {
 const a = Buffer.from(expected), b = Buffer.from(given ?? '');
 return a.length === b.length && timingSafeEqual(a, b);
}

// Nonces and sessions live in memory, so a server restart signs the browser out.
export class Sessions {
 private readonly nonces = new Map<string, number>(); // sha256(nonce) -> expiresAt, oldest first
 private readonly sessions = new Map<string, Session>();
 constructor(private readonly now: () => number = Date.now) {}

 issueNonce(): string {
  const now = this.now();
  for (const [key, expiresAt] of this.nonces) if (now > expiresAt) this.nonces.delete(key);
  const nonce = randomBytes(32).toString('base64url');
  this.nonces.set(digest(nonce), now + NONCE_MS);
  while (this.nonces.size > MAX_NONCES) this.nonces.delete(this.nonces.keys().next().value!);
  return nonce;
 }

 // Single use: the entry is removed whatever the outcome.
 exchange(nonce: string): Session | undefined {
  const now = this.now(), key = digest(nonce), expiresAt = this.nonces.get(key);
  this.nonces.delete(key);
  if (expiresAt === undefined || now > expiresAt) return undefined;
  const session: Session = { id: secret(), csrf: secret(), expires: now + IDLE_MS, cookieSetAt: now };
  this.sessions.set(session.id, session);
  return session;
 }

 // Sliding idle expiry. renewCookie asks the caller to re-set the cookie, at most once a minute.
 touch(id: string): { csrf: string; renewCookie: boolean } | undefined {
  const now = this.now(), session = this.sessions.get(id);
  if (!session || now > session.expires) { this.sessions.delete(id); return undefined; }
  session.expires = now + IDLE_MS;
  const renewCookie = now - session.cookieSetAt > RENEW_MS;
  if (renewCookie) session.cookieSetAt = now;
  return { csrf: session.csrf, renewCookie };
 }
}
