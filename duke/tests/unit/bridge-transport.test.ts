import { afterEach, describe, expect, it } from 'vitest';
import { chmodSync, mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { MentatBridge } from '../../packages/server/src/bridge';

const dirs: string[] = [], bridges: MentatBridge[] = [];
afterEach(() => { for (const bridge of bridges.splice(0)) bridge.close(); for (const dir of dirs.splice(0)) rmSync(dir, { recursive: true, force: true }); });
const capabilities = ['initialize', 'specification.get', 'runs.list', 'project.inspect', 'approval.prepare', 'approval.commit', 'verification.start', 'verification.cancel', 'operation.get', 'runs.get', 'acceptance.prepare', 'acceptance.commit', 'evidence.export', 'evidence.compare'];
function fixture(hello: unknown, response: string) {
  const dir = mkdtempSync(join(tmpdir(), 'cockpit-transport-')); dirs.push(dir);
  const bin = join(dir, 'bridge');
  writeFileSync(bin, `#!${process.execPath}\nconst readline = require('node:readline');\nreadline.createInterface({input:process.stdin}).on('line', line => { const request = JSON.parse(line); if (request.method === 'initialize') console.log(JSON.stringify({id:request.id,result:${JSON.stringify(hello)}})); else ${response} });\n`);
  chmodSync(bin, 0o755); const bridge = new MentatBridge(bin, join(dir, 'state')); bridges.push(bridge); return bridge;
}
const validHello = { version: 1, instanceId: 'fixture', capabilities };

describe('Mentat bridge transport', () => {
  it('accepts the complete interface and ignores additive capabilities', async () => {
    const bridge = fixture({ ...validHello, capabilities: [...capabilities, 'future.method'] }, `console.log(JSON.stringify({id:request.id,result:{status:'approved',runner:'host',claims:[]}}))`);
    await expect(bridge.call('project.inspect')).resolves.toMatchObject({ status: 'approved', runner: 'host' });
  });
  it('exposes optional capabilities only after a valid handshake and clears them on disconnect', async () => {
    const newer = fixture({...validHello, capabilities:[...capabilities, 'evidence.inspect', 'evidence.compareScoped']}, `console.log(JSON.stringify({id:request.id,result:{status:'approved',runner:'host',claims:[]}}))`);
    expect(newer.supports('evidence.inspect', 'evidence.compareScoped')).toBe(false);
    await newer.call('initialize');
    expect(newer.supports('evidence.inspect', 'evidence.compareScoped')).toBe(true);
    newer.close();
    expect(newer.supports('evidence.inspect', 'evidence.compareScoped')).toBe(false);
    const older = fixture(validHello, `console.log(JSON.stringify({id:request.id,result:{status:'approved',runner:'host',claims:[]}}))`);
    await older.call('initialize');
    expect(older.supports('evidence.inspect', 'evidence.compareScoped')).toBe(false);
  });
  it('refuses a bridge missing a required capability before sending operational requests', async () => {
    const bridge = fixture({ ...validHello, capabilities: capabilities.filter(c => c !== 'runs.get') }, `console.log(JSON.stringify({id:request.id,result:{status:'approved',runner:'host',claims:[]}}))`);
    await expect(bridge.call('project.inspect')).rejects.toThrow(/capabilit|runs\.get/i);
  });
  it.each([
    { version: 2, instanceId: 'fixture', capabilities },
    { version: 1, instanceId: 'fixture', capabilities: [42] },
    { version: 1, capabilities },
  ])('rejects a malformed initialize result: %j', async hello => {
    const bridge = fixture(hello, `console.log(JSON.stringify({id:request.id,result:{status:'approved',runner:'host',claims:[]}}))`);
    await expect(bridge.call('project.inspect')).rejects.toThrow();
  });
  it('rejects malformed JSON and invalid operation results', async () => {
    const malformed = fixture(validHello, `console.log('{not json')`);
    await expect(malformed.call('project.inspect')).rejects.toThrow(/malformed|protocol/i);
    const invalid = fixture(validHello, `console.log(JSON.stringify({id:request.id,result:{status:'approved',runner:'host'}}))`);
    await expect(invalid.call('project.inspect')).rejects.toThrow();
  });
});
