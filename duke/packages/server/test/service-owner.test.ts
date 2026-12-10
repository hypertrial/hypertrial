import { describe, expect, it } from 'vitest';
import { EventEmitter } from 'node:events';
import { mkdtempSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import Database from 'better-sqlite3';
import { DukeService } from '../src/service';

// The owner record holds this process's pid. If close() left it, a reused pid could block the next start.
describe('runtime owner', () => {
  it('a clean close removes runtime/owner from the database', () => {
    const dataDir = mkdtempSync(join(tmpdir(), 'duke-owner-'));
    try {
      const bridge = Object.assign(new EventEmitter(), { close() {} });
      const service = new DukeService({ dataDir, mentatBin: '/missing', bridge: bridge as never, claude: { inspect: async () => ({ models: [], authenticated: false, sandboxSupported: false, version: 'test', detail: 'Claude is not used by this test.' }) } as never });
      service.close();
      const db = new Database(join(dataDir, 'duke.sqlite'), { readonly: true });
      try {
        expect(db.prepare("SELECT 1 FROM records WHERE kind='runtime' AND id='owner'").get()).toBeUndefined();
      } finally {
        db.close();
      }
    } finally {
      rmSync(dataDir, { recursive: true, force: true });
    }
  });
});
