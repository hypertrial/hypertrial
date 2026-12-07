import { randomUUID } from 'node:crypto';
import type Database from 'better-sqlite3';
import type { Message, TaskLogPage } from '@hypertrial/contracts';

const MESSAGE_LIMIT = 1024 * 1024;
const RETENTION_LIMIT = 50 * 1024 * 1024;
const PAGE_BYTES = 512 * 1024;
type Row = { seq: number; value: string; chars: number };

export class TaskLog {
 constructor(private db: Database.Database) {
  db.exec(`CREATE TABLE IF NOT EXISTS task_log (seq INTEGER PRIMARY KEY AUTOINCREMENT, task_id TEXT NOT NULL, message_id TEXT NOT NULL, role TEXT NOT NULL, value TEXT NOT NULL, chars INTEGER NOT NULL, UNIQUE(task_id,message_id));
   CREATE INDEX IF NOT EXISTS task_log_task_seq ON task_log(task_id,seq);
   CREATE INDEX IF NOT EXISTS task_log_task_role_seq ON task_log(task_id,role,seq);
   CREATE TABLE IF NOT EXISTS task_log_totals (task_id TEXT PRIMARY KEY, chars INTEGER NOT NULL, count INTEGER NOT NULL);`);
  db.transaction(() => {
   const insert = db.prepare('INSERT INTO task_log(task_id,message_id,role,value,chars) VALUES (?,?,?,?,?)');
   const totals = db.prepare('INSERT INTO task_log_totals(task_id,chars,count) VALUES (?,?,?)');
   for (const row of db.prepare("SELECT id,value FROM records WHERE kind='messages'").all() as {id:string;value:string}[]) {
    const messages = JSON.parse(row.value) as Message[];
    let chars = 0;
    for (const message of messages) { insert.run(row.id,message.id,message.role,JSON.stringify(message),message.text.length); chars += message.text.length; }
    totals.run(row.id,chars,messages.length);
   }
   db.prepare("DELETE FROM records WHERE kind='messages'").run();
  })();
 }
 append(taskId: string, input: Omit<Message, 'id' | 'createdAt'>) {
  this.db.transaction(() => {
   const text = input.text.length > MESSAGE_LIMIT ? input.text.slice(0,MESSAGE_LIMIT) + '\n[Output truncated at 1 MiB]' : input.text;
   const last = this.db.prepare('SELECT seq,value,chars FROM task_log WHERE task_id=? ORDER BY seq DESC LIMIT 1').get(taskId) as Row | undefined;
   const previous = last && JSON.parse(last.value) as Message | undefined;
   let countDelta = 1;
   if (last && previous && input.role === 'assistant' && previous.role === 'assistant' && previous.text.length + text.length < MESSAGE_LIMIT) {
    previous.text += text;
    this.db.prepare('UPDATE task_log SET value=?,chars=? WHERE seq=?').run(JSON.stringify(previous),previous.text.length,last.seq);
    countDelta = 0;
   } else {
    const message: Message = {...input,text,id:randomUUID(),createdAt:new Date().toISOString()};
    this.db.prepare('INSERT INTO task_log(task_id,message_id,role,value,chars) VALUES (?,?,?,?,?)').run(taskId,message.id,message.role,JSON.stringify(message),text.length);
   }
   this.db.prepare('INSERT INTO task_log_totals(task_id,chars,count) VALUES (?,?,?) ON CONFLICT(task_id) DO UPDATE SET chars=chars+excluded.chars,count=count+excluded.count').run(taskId,text.length,countDelta);
   const total = this.db.prepare('SELECT chars,count FROM task_log_totals WHERE task_id=?').get(taskId) as {chars:number;count:number};
   const oldest = this.db.prepare('SELECT seq,chars FROM task_log WHERE task_id=? ORDER BY seq LIMIT 1');
   const remove = this.db.prepare('DELETE FROM task_log WHERE seq=?');
   while (total.chars > RETENTION_LIMIT && total.count > 2) { const row = oldest.get(taskId) as Row; remove.run(row.seq); total.chars -= row.chars; total.count--; }
   this.db.prepare('UPDATE task_log_totals SET chars=?,count=? WHERE task_id=?').run(total.chars,total.count,taskId);
  })();
 }
 all(taskId: string): Message[] { return (this.db.prepare('SELECT value FROM task_log WHERE task_id=? ORDER BY seq').all(taskId) as Row[]).map(row => JSON.parse(row.value)); }
 system(taskId: string): Message[] { return (this.db.prepare("SELECT value FROM task_log WHERE task_id=? AND role='system' ORDER BY seq").all(taskId) as Row[]).map(row => JSON.parse(row.value)); }
 page(taskId: string, before?: string, limit = 100): TaskLogPage {
  const size = Number.isFinite(limit) ? Math.max(1,Math.min(100,Math.floor(limit))) : 100;
  const cursor = before ? this.db.prepare('SELECT seq FROM task_log WHERE task_id=? AND message_id=?').get(taskId,before) as {seq:number} | undefined : undefined;
  if (before && !cursor) return {messages:[],nextBefore:null};
  const rows = this.db.prepare('SELECT seq,value,chars FROM task_log WHERE task_id=? AND seq<? ORDER BY seq DESC LIMIT ?').iterate(taskId,cursor?.seq ?? Number.MAX_SAFE_INTEGER,size + 1) as Iterable<Row>;
  const messages: Message[] = []; let bytes = 0; let hasMore = false;
  for (const row of rows) { const length = Buffer.byteLength(row.value); if (messages.length >= size || (messages.length > 0 && bytes + length > PAGE_BYTES)) { hasMore = true; break; } messages.push(JSON.parse(row.value)); bytes += length; }
  return {messages:messages.reverse(),nextBefore:hasMore ? messages[0].id : null};
 }
}
