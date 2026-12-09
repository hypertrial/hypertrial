import { execFileSync } from 'node:child_process';
import { describe, expect, it } from 'vitest';
import { runSandboxProbe, signedIn } from './claude';

// Real SDK run: needs `ant` signed in. Skipped otherwise, like the Docker-backed tests. One run costs about $0.002.
function antSignedIn(): boolean {
  try { return signedIn(execFileSync('ant', ['auth', 'status'], { encoding: 'utf8', stdio: ['ignore', 'pipe', 'ignore'] })); }
  catch (error) { return signedIn(String((error as { stdout?: string }).stdout ?? '')); }
}
const signed = antSignedIn();

describe.skipIf(!signed)(signed ? 'Claude sandbox probe (real SDK)' : 'Claude sandbox probe (skipped: ant is not signed in)', () => {
  it('passes the Seatbelt readiness probe with the task configuration, under $0.01', async () => {
    const result = await runSandboxProbe();
    console.info('probe cost', result.costUsd);
    expect(result.ok, result.detail).toBe(true);
    expect(result.costUsd).toBeLessThan(0.01);
  }, 180_000);
});
