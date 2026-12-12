import { afterEach, describe, expect, it, vi } from 'vitest';
import { chmodSync, existsSync, mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { CoreBridge, CoreError, CoreNotSent } from '../../packages/server/src/bridge';

const dirs: string[] = [], bridges: CoreBridge[] = [];
afterEach(() => { vi.restoreAllMocks(); for (const bridge of bridges.splice(0)) bridge.close(); for (const dir of dirs.splice(0)) rmSync(dir, { recursive: true, force: true }); });
const pin = { version: '0.2.0', packageDigest: 'a'.repeat(64) };
const hello = { protocol: 2, instanceId: 'fixture', core: pin };
// The fake answers initialize only for protocol 2, so a successful handshake also proves the request protocol.
function fixture(result: unknown, response: string, pinned: () => typeof pin = () => pin) {
  const dir = mkdtempSync(join(tmpdir(), 'duke-transport-')); dirs.push(dir);
  const bin = join(dir, 'bridge'), spawned = join(dir, 'spawned');
  writeFileSync(bin, `#!${process.execPath}\nconst fs = require('node:fs'); fs.writeFileSync(${JSON.stringify(spawned)}, 'spawned');\nconst readline = require('node:readline');\nreadline.createInterface({input:process.stdin}).on('line', line => { const request = JSON.parse(line); if (request.method === 'initialize') console.log(JSON.stringify(request.params?.protocol === 2 ? {id:request.id,result:${JSON.stringify(result)}} : {id:request.id,error:{code:'unsupported',message:'Unsupported protocol'}})); else ${response} });\n`);
  chmodSync(bin, 0o755);
  const bridge = new CoreBridge(bin, join(dir, 'state'), pinned); bridges.push(bridge);
  return { bridge, spawned, dir };
}
const ok = `console.log(JSON.stringify({id:request.id,result:{status:'approved',rows:[]}}))`;

describe('Hypertrial bridge transport', () => {
  it('speaks protocol 2 and forwards operational calls once the paired identity matches', async () => {
    const { bridge } = fixture(hello, ok);
    await expect(bridge.call('probe')).resolves.toMatchObject({ status: 'approved' });
  });
  it('refuses a bridge whose Hypertrial digest differs from the pin, without calling any method', async () => {
    const marker = join(mkdtempSync(join(tmpdir(), 'duke-transport-marker-')), 'operational'); dirs.push(marker.replace(/\/operational$/, ''));
    const { bridge, spawned } = fixture({ ...hello, core: { ...pin, packageDigest: 'b'.repeat(64) } }, `require('node:fs').writeFileSync(${JSON.stringify(marker)}, 'called')`);
    await expect(bridge.call('probe')).rejects.toThrow(/not the paired build.*expects Hypertrial 0\.2\.0/);
    expect(existsSync(spawned)).toBe(true);
    expect(existsSync(marker)).toBe(false);
  });
  it('refuses a bridge whose Hypertrial version differs from the pin', async () => {
    const { bridge } = fixture({ ...hello, core: { ...pin, version: '0.3.0' } }, ok);
    await expect(bridge.call('probe')).rejects.toThrow(/not the paired build/);
  });
  it('does not start a bridge when the expected Hypertrial identity is unavailable', async () => {
    const { bridge, spawned } = fixture(hello, ok, () => { throw new Error('The in-tree Hypertrial build is missing at .venv/bin/hypertrial.'); });
    await expect(bridge.call('probe')).rejects.toThrow(/in-tree Hypertrial build is missing/);
    expect(existsSync(spawned)).toBe(false);
  });
  it.each([
    { ...hello, protocol: 1 },
    { protocol: 2, instanceId: 'fixture' },
    { protocol: 2, instanceId: 'fixture', core: { version: '0.2.0' } },
    { protocol: 2, instanceId: 'fixture', core: { version: '0.2.0', packageDigest: 'UNPINNED' } },
    { protocol: 2, instanceId: '  ', core: pin },
  ])('rejects a malformed initialize result: %j', async result => {
    const { bridge } = fixture(result, ok);
    await expect(bridge.call('probe')).rejects.toThrow(/invalid protocol 2 initialize response/);
  });
  it('keeps Hypertrial refusal codes on rejected calls', async () => {
    const { bridge } = fixture(hello, `console.log(JSON.stringify({id:request.id,error:{code:'stale',message:'Reviewed subject changed'}}))`);
    const error = await bridge.call('probe').catch((failure: unknown) => failure);
    expect(error).toBeInstanceOf(CoreError);
    expect(error).toMatchObject({ code: 'stale', message: 'Reviewed subject changed' });
  });
  it('ignores a valid late response without disrupting another pending call', async () => {
    const { bridge } = fixture(hello, `{
      const result={status:'approved',rows:[]};
      if(request.params.hold === 'first') globalThis.first=request.id;
      else if(request.params.hold === 'second') globalThis.second=request.id;
      else { for(const id of [globalThis.first,globalThis.second,request.id]) console.log(JSON.stringify({id,result})); }
    }`);
    await bridge.call('initialize');
    const original = globalThis.setTimeout;
    const callbacks: Array<() => void> = [];
    vi.spyOn(globalThis, 'setTimeout').mockImplementation(((fn: (...args:any[])=>void, ms?:number, ...args:any[]) => {
      if (ms === 30000) { const timer=original(() => fn(...args), ms); callbacks.push(() => { clearTimeout(timer); fn(...args); }); return timer; }
      return original(fn, ms, ...args);
    }) as typeof setTimeout);
    const first=bridge.call('probe',{hold:'first'});
    const firstRejected=expect(first).rejects.toThrow('timed out');
    await vi.waitFor(()=>expect(callbacks).toHaveLength(1));
    callbacks[0](); await firstRejected;
    const second=bridge.call('probe',{hold:'second'});
    await vi.waitFor(()=>expect(callbacks).toHaveLength(2));
    const release=bridge.call('probe');
    await expect(second).resolves.toMatchObject({status:'approved'});
    await expect(release).resolves.toMatchObject({status:'approved'});
  });
  it('fails closed on an unknown response ID while a request is pending', async () => {
    const { bridge } = fixture(hello, `console.log(JSON.stringify({id:request.id+100,result:{status:'approved',rows:[]}}))`);
    await expect(bridge.call('probe')).rejects.toThrow(/malformed|unexpected|protocol/i);
  });
  it('refuses calls after close as not sent', async () => {
    const { bridge } = fixture(hello, ok);
    bridge.close();
    const error = await bridge.call('probe').catch((failure: unknown) => failure);
    expect(error).toBeInstanceOf(CoreNotSent);
    expect(error).toMatchObject({ message: expect.stringMatching(/closed/) });
  });
  // A fake bridge that answers initialize, records stdin end as 'eof' and SIGTERM as 'signal'. It exits on stdin end only when exitOnEof is set.
  async function lifecycle(exitOnEof: boolean) {
    const dir = mkdtempSync(join(tmpdir(), 'duke-transport-life-')); dirs.push(dir);
    const bin = join(dir, 'bridge');
    const mark = (name: string) => `require('node:fs').writeFileSync(${JSON.stringify(join(dir, name))}, ${JSON.stringify(name)})`;
    writeFileSync(bin, `#!${process.execPath}\nconst readline = require('node:readline');\nreadline.createInterface({ input: process.stdin }).on('line', line => console.log(JSON.stringify({ id: JSON.parse(line).id, result: ${JSON.stringify(hello)} }))).on('close', () => { ${mark('eof')}; ${exitOnEof ? 'process.exit(0);' : 'setInterval(() => {}, 1000);'} });\nprocess.on('SIGTERM', () => { ${mark('signal')}; process.exit(0); });\n`);
    chmodSync(bin, 0o755);
    const bridge = new CoreBridge(bin, join(dir, 'state'), () => pin); bridges.push(bridge);
    await bridge.call('initialize');
    return { bridge, eof: join(dir, 'eof'), signal: join(dir, 'signal') };
  }
  it('closing ends stdin and waits for a bridge that exits on its own, without signalling it', async () => {
    const { bridge, eof, signal } = await lifecycle(true);
    await bridge.close();
    expect(existsSync(eof)).toBe(true);
    expect(existsSync(signal)).toBe(false);
  });
  it('closing signals a bridge that ignores stdin end, after it has had time to exit', async () => {
    const { bridge, eof, signal } = await lifecycle(false);
    await bridge.close();
    expect(existsSync(eof)).toBe(true);
    expect(existsSync(signal)).toBe(true);
  }, 15000);
  it('a second close waits for the first shutdown instead of resolving early', async () => {
    const { bridge, signal } = await lifecycle(false);
    const first = bridge.close();
    await bridge.close();
    expect(existsSync(signal)).toBe(true);
    await first;
  }, 15000);
  it('close waits for a child that a malformed line already began stopping', async () => {
    const dir = mkdtempSync(join(tmpdir(), 'duke-transport-fail-')); dirs.push(dir);
    const bin = join(dir, 'bridge'), exited = join(dir, 'exited');
    // Ignores stdin end, so only SIGTERM stops it; it exits 500 ms later and leaves a mark.
    writeFileSync(bin, `#!${process.execPath}\nconst readline = require('node:readline');\nreadline.createInterface({ input: process.stdin }).on('line', line => { const request = JSON.parse(line); if (request.method === 'initialize') console.log(JSON.stringify({ id: request.id, result: ${JSON.stringify(hello)} })); else console.log('{not json'); });\nsetInterval(() => {}, 1000);\nprocess.on('SIGTERM', () => setTimeout(() => { require('node:fs').writeFileSync(${JSON.stringify(exited)}, 'exited'); process.exit(0); }, 500));\n`);
    chmodSync(bin, 0o755);
    const bridge = new CoreBridge(bin, join(dir, 'state'), () => pin); bridges.push(bridge);
    await bridge.call('initialize');
    await expect(bridge.call('probe')).rejects.toThrow(/malformed/i);
    await bridge.close();
    expect(existsSync(exited)).toBe(true);
  }, 15000);
  it('fails the bridge, without crashing, when Hypertrial exits while a request is being written', async () => {
    const dir = mkdtempSync(join(tmpdir(), 'duke-transport-exit-')); dirs.push(dir);
    const bin = join(dir, 'bridge');
    // Answers initialize, then exits on the next chunk, so the large request's write meets a closed pipe.
    writeFileSync(bin, `#!${process.execPath}\nlet started = false;\nprocess.stdin.on('data', chunk => {\n  if (!started) { started = true; console.log(JSON.stringify({ id: JSON.parse(chunk.toString().split('\\n')[0]).id, result: ${JSON.stringify(hello)} })); return; }\n  process.exit(0);\n});\n`);
    chmodSync(bin, 0o755);
    const exiting = new CoreBridge(bin, join(dir, 'state'), () => pin); bridges.push(exiting);
    await expect(exiting.call('probe', { padding: 'x'.repeat(8 * 1024 * 1024) })).rejects.toThrow(/EPIPE|disconnected|write/i);
  });
  it('fails closed on a frame larger than 1 MiB', async () => {
    const { bridge } = fixture(hello, `console.log(JSON.stringify({id:request.id,result:{status:'approved',rows:[],padding:'x'.repeat(1100000)}}))`);
    await expect(bridge.call('probe')).rejects.toThrow(/1 MiB/);
  });
  it('rejects malformed JSON and invalid operation results', async () => {
    const malformed = fixture(hello, `console.log('{not json')`);
    await expect(malformed.bridge.call('probe')).rejects.toThrow(/malformed|protocol/i);
    const invalid = fixture(hello, `console.log(JSON.stringify({id:request.id,result:{status:'approved'}}))`);
    await expect(invalid.bridge.call('operation.get')).rejects.toThrow();
  });
});
