import { useMutation, useQueryClient } from '@tanstack/react-query';
import type { AuditListItem } from '@hypertrial/contracts';
import { deleteAudit } from './api';
import { ErrorNotice, Dialog } from './ui';

// The confirmation for erasing an audit. Hypertrial refuses a delete it cannot make (409); its message is shown here and the audit stays.
export default function DeleteAuditDialog({ audit, close, deleted }: { audit: Pick<AuditListItem, 'id' | 'number'>; close: () => void; deleted: () => void }) {
  const client = useQueryClient();
  const remove = useMutation({
    mutationFn: () => deleteAudit(audit.id),
    onSuccess: () => {
      client.removeQueries({ queryKey: ['chat-draft', audit.id] });
      client.removeQueries({ queryKey: ['review-progress', audit.id] });
      deleted();
    },
    onSettled: () => void client.invalidateQueries({ queryKey: ['audits'] }),
  });
  return <Dialog title="Delete Audit?" close={close} locked={remove.isPending}>
    <p className="dialog-copy">This erases Audit {audit.number} from disk for good. It cannot be recovered.</p>
    <ErrorNotice error={remove.error}/>
    <div className="dialog-actions">
      <button className="button secondary" data-autofocus onClick={close} disabled={remove.isPending}>Cancel</button>
      <button className="button destructive" disabled={remove.isPending} onClick={() => remove.mutate()}>Delete Audit</button>
    </div>
  </Dialog>;
}
