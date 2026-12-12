import { useMutation, useQueryClient } from '@tanstack/react-query';
import { cancelAudit, runAudit } from './api';

// The audit's mutations. Each one refreshes the audit, its specification and the project's audit list when it settles.
export function useAuditActions(auditId: string, projectId?: string) {
  const client = useQueryClient();
  const refresh = () => Promise.all([
    client.invalidateQueries({ queryKey: ['audit', auditId] }),
    client.invalidateQueries({ queryKey: ['cas', auditId] }),
    client.invalidateQueries({ queryKey: projectId ? ['audits', projectId] : ['audits'] }),
  ]);
  const run = useMutation({ mutationFn: () => runAudit(auditId), onSettled: () => void refresh() });
  const cancel = useMutation({ mutationFn: () => cancelAudit(auditId), onSettled: () => void refresh() });
  return { run, cancel, refresh };
}
