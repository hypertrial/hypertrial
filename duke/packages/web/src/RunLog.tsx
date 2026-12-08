import { useEffect, useId, useRef, useState } from 'react';
import type { AuditLogPage } from '@hypertrial/contracts';
import { request } from './api';
import { ErrorNotice } from './ui';
import './run-hardening.css';

// RunLog({path, active, logBytes?}): a run's run.log, paged by byte offset through its log route (such as /audits/ID/log or
// /autonomy/runs/ID/log). A new `logBytes` (the log size from the latest update event) fetches the new bytes at once; while
// `active`, a 15 s safety fetch also runs. Paging stops at `done`. The browser keeps the last 256 KiB.
const LIMIT = 256 * 1024;
const encoder = new TextEncoder();
const decoder = new TextDecoder();

// The server counts UTF-8 bytes, so the limit applies to the encoded text, cut back to a line start.
function keepTail(text: string): string {
  const bytes = encoder.encode(text);
  if (bytes.length <= LIMIT) return text;
  const tail = decoder.decode(bytes.subarray(bytes.length - LIMIT));
  const newline = tail.indexOf('\n');
  return newline < 0 ? tail : tail.slice(newline + 1);
}

interface Cursor { path: string; text: string; next?: number; done: boolean }

export function RunLog({ path, active, logBytes }: { path: string; active: boolean; logBytes?: number }) {
  const cursor = useRef<Cursor>({ path, text: '', done: false });
  const [view, setView] = useState<Cursor>(cursor.current);
  const [tick, setTick] = useState(0);
  const [follow, setFollow] = useState(true);
  const [error, setError] = useState<unknown>();
  const titleId = useId();
  const output = useRef<HTMLPreElement>(null);

  useEffect(() => {
    const controller = new AbortController();
    const pull = async () => {
      if (cursor.current.path !== path) cursor.current = { path, text: '', done: false };
      try {
        while (!cursor.current.done) {
          const { next, text } = cursor.current;
          const query = next === undefined ? '' : `?after=${next}`;
          const page = await request<AuditLogPage>(`${path}${query}`, { signal: controller.signal });
          // A superseded pull stops here, so only one pull advances the cursor.
          if (controller.signal.aborted) return;
          const moved = next === undefined || page.next > next;
          cursor.current = { path, text: keepTail((next === undefined ? '' : text) + page.text), next: page.next, done: page.done };
          setView(cursor.current);
          setError(undefined);
          if (page.done || !moved || page.next >= page.size) return;
        }
      } catch (caught) {
        if (!controller.signal.aborted) setError(caught);
      }
    };
    void pull();
    return () => controller.abort();
  }, [path, active, logBytes, tick]);

  useEffect(() => {
    if (!active || view.done) return;
    const timer = window.setInterval(() => setTick(value => value + 1), 15_000);
    return () => window.clearInterval(timer);
  }, [active, view.done]);

  useEffect(() => {
    const element = output.current;
    if (follow && element) element.scrollTop = element.scrollHeight;
  }, [follow, view.text]);

  const current = view.path === path ? view : undefined;
  const status = !current ? 'Loading the log…'
    : current.done ? 'The run has finished. The log stays readable.'
    : follow ? 'Following the newest lines. Select Follow to stop.'
    : 'Not following. Select Follow to return to the newest lines.';

  return <section className="run-log" aria-labelledby={titleId}>
    <div className="run-log-head">
      <h2 id={titleId}>Log</h2>
      <button className="button secondary" aria-pressed={follow} onClick={() => setFollow(!follow)}>Follow</button>
    </div>
    <ErrorNotice error={error}/>
    <p className="run-log-note" role="status">{status}</p>
    <pre ref={output} className="run-log-output" role="log" aria-label="Run Log" tabIndex={0}>{current?.text}</pre>
    <p className="run-log-note">Keeps the last 256 KiB of the log.</p>
  </section>;
}
