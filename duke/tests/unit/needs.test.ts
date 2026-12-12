import { describe, expect, it } from 'vitest';
import { deriveNeeds } from '../../packages/server/src/needs.js';
import type { ReadinessCheck } from '../../packages/contracts/src/index.js';

const ready: ReadinessCheck[] = [
  { id: 'core', label: 'Hypertrial Bridge', status: 'ready', detail: 'Paired Hypertrial bridge connected.' },
  { id: 'runner', label: 'Runner', status: 'ready', detail: 'Runner is running.' },
];

describe('deriveNeeds', () => {
  it('has nothing to show when every setup check is ready', () => {
    expect(deriveNeeds({ projects: [], readiness: ready })).toEqual({ items: [] });
  });
  it('names each setup check that is missing or in error, and opens Settings', () => {
    const readiness: ReadinessCheck[] = [
      { id: 'core', label: 'Hypertrial Bridge', status: 'missing', detail: 'Start the in-tree build.' },
      { id: 'runner', label: 'Runner', status: 'error', detail: 'Runner drifted.' },
    ];
    expect(deriveNeeds({ projects: [], readiness }).items).toEqual([
      { id: 'setup:core', kind: 'setup', title: 'Hypertrial Bridge', detail: 'Start the in-tree build.', action: 'Open Settings' },
      { id: 'setup:runner', kind: 'setup', title: 'Runner', detail: 'Runner drifted.', action: 'Open Settings' },
    ]);
  });
  it('does not name a check whose status is unknown', () => {
    const readiness: ReadinessCheck[] = [{ id: 'runner', label: 'Runner', status: 'unknown', detail: 'Runner status is unavailable.' }];
    expect(deriveNeeds({ projects: [], readiness }).items).toEqual([]);
  });
});
