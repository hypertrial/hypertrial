import { describe, expect, it } from 'vitest';
import { runSandboxProbe } from './claude';

// Real paid SDK run (about $0.002): only with DUKE_LIVE_CLAUDE=1 and `ant` signed in, never in a default gate.
const live = process.env.DUKE_LIVE_CLAUDE === '1';

describe.skipIf(!live)(live ? 'Claude sandbox probe (real SDK)' : 'Claude sandbox probe (skipped: set DUKE_LIVE_CLAUDE=1)', () => {
  it('passes the Seatbelt readiness probe with the task configuration, under $0.01', async () => {
    const result = await runSandboxProbe();
    console.info('probe cost', result.costUsd);
    expect(result.ok, result.detail).toBe(true);
    expect(result.costUsd).toBeLessThan(0.01);
  }, 180_000);
});
