import { describe, expect, it } from 'vitest';
import { createRequire } from 'node:module';
const require = createRequire(new URL('../../packages/server/package.json', import.meta.url));
const Database = require('better-sqlite3') as typeof import('../../packages/server/node_modules/better-sqlite3');
import { TaskLog } from '../../packages/server/src/task-log';

function database() {
 const db = new Database(':memory:');
 db.exec('CREATE TABLE records (kind TEXT NOT NULL, id TEXT NOT NULL, value TEXT NOT NULL, PRIMARY KEY(kind,id))');
 return db;
}

describe('TaskLog', () => {
 it('migrates legacy messages atomically and preserves their order and identities', () => {
  const db = database();
  const messages = [{id:'one',role:'user',text:'hello',createdAt:'2020-01-01'}, {id:'two',role:'system',text:'notice',createdAt:'2020-01-02'}];
  db.prepare('INSERT INTO records VALUES (?,?,?)').run('messages','task',JSON.stringify(messages));
  const log = new TaskLog(db);
  expect(log.all('task')).toEqual(messages);
  expect(log.system('task')).toEqual([messages[1]]);
  expect(new TaskLog(db).all('task')).toEqual(messages);
  expect(db.prepare("SELECT count(*) AS count FROM records WHERE kind='messages'").get()).toEqual({count:0});
  db.close();
 });
 it('rolls back migration on malformed records', () => {
  const db = database();
  db.prepare('INSERT INTO records VALUES (?,?,?)').run('messages','good',JSON.stringify([{id:'one',role:'user',text:'a',createdAt:'now'}]));
  db.prepare('INSERT INTO records VALUES (?,?,?)').run('messages','bad','invalid');
  expect(() => new TaskLog(db)).toThrow();
  expect(db.prepare('SELECT count(*) AS count FROM task_log').get()).toEqual({count:0});
  expect(db.prepare("SELECT count(*) AS count FROM records WHERE kind='messages'").get()).toEqual({count:2});
  db.close();
 });
 it('merges assistant tails, caps messages and retains only recent rows', () => {
  const db = database(); const log = new TaskLog(db);
  log.append('task',{role:'assistant',text:'one'}); log.append('task',{role:'assistant',text:'two'});
  expect(log.all('task').map(m=>m.text)).toEqual(['onetwo']);
  for (let i=0;i<52;i++) log.append('task',{role:'tool',text:'x'.repeat(1024*1024+1)});
  const messages = log.all('task');
  expect(messages.length).toBeLessThan(52);
  expect(messages.at(-1)?.text).toHaveLength(1024*1024 + '\n[Output truncated at 1 MiB]'.length);
  expect(messages.reduce((n,m)=>n+m.text.length,0)).toBeLessThanOrEqual(50*1024*1024);
  db.close();
 });
 it('pages backward with stable cursors and a byte budget', () => {
  const db = database(); const log = new TaskLog(db);
  for (let i=0;i<5;i++) log.append('task',{role:'user',text:String(i).repeat(300000)});
  const newest=log.page('task',undefined,100); expect(newest.messages.map(m=>m.text[0])).toEqual(['4']);
  log.append('task',{role:'user',text:'new'});
  const previous=log.page('task',newest.nextBefore!,100); expect(previous.messages.map(m=>m.text[0])).toEqual(['3']);
  const oversized=log.page('task',undefined,1); expect(oversized.messages.map(m=>m.text)).toEqual(['new']);
  expect(log.page('other',newest.nextBefore!).messages).toEqual([]);
  db.close();
 });
});
