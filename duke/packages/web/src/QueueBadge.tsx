import { useState } from 'react';
import type { QueueEntry } from '@hypertrial/contracts';
import { Dialog } from './ui';
import './audit-run.css';
import './run-hardening.css';

// QueueBadge({entries, auditId?}): the runner queue for the header. It renders nothing while the queue is empty.
// `auditId` is this workspace's audit; its entry gives the position. Foreign entries show only kind, position and status.
const kinds: Record<QueueEntry['kind'], string> = { audit: 'Audit', verification: 'Verification', autonomy: 'Autonomy' };

export function QueueBadge({ entries, auditId }: { entries: QueueEntry[]; auditId?: string }) {
  const [open, setOpen] = useState(false);
  if (!entries.length) return null;
  const mine = auditId ? entries.find(entry => entry.kind === 'audit' && entry.local && entry.ref === auditId) : undefined;
  const mineText = mine && (mine.running ? 'Your audit is running.' : `Your audit is waiting at position ${mine.position}.`);
  return <div className="queue-badge">
    <button className="button secondary" aria-haspopup="dialog" onClick={() => setOpen(true)}>Runner Queue · {entries.length}</button>
    {mineText && <span className="queue-position">{mineText}</span>}
    {open && <Dialog title="Runner Queue" className="queue-dialog" close={() => setOpen(false)}>
      <p className="dialog-copy">Mentat runs one job on the runner at a time, in the order the jobs were queued. A waiting job starts when the jobs ahead of it finish.</p>
      <div className="audit-scroll" role="region" aria-label="Runner Queue" tabIndex={0}>
        <table className="audit-table">
          <thead><tr><th scope="col">Position</th><th scope="col">Kind</th><th scope="col">Target</th><th scope="col">Status</th></tr></thead>
          <tbody>{entries.map(entry => <tr key={entry.position}>
            <td>{entry.position}</td>
            <td>{kinds[entry.kind]}</td>
            <td>{entry.local ? entry.label : 'Another Mentat State'}</td>
            <td>{entry.running ? 'Running' : 'Waiting'}</td>
          </tr>)}</tbody>
        </table>
      </div>
    </Dialog>}
  </div>;
}
