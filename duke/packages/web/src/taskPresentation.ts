import { evidenceFreshness, type Project, type Task } from '@hypertrial/contracts';

const phases: Record<Task['status'], string> = {
  queued: 'Queued',
  starting: 'Starting',
  running: 'Running',
  waiting: 'Waiting for you',
  capturing: 'Capturing',
  verifying: 'Verifying',
  review: 'Candidate ready',
  interrupted: 'Interrupted',
  failed: 'Failed',
  canceled: 'Canceled',
  accepted: 'Accepted',
};

export function taskPhase(task: Task) {
  if (task.status === 'review' || task.status === 'accepted') {
    if (!task.candidateRevision) return 'No candidate';
    if (task.status === 'accepted' && (!task.assurance.accepted || evidenceFreshness(task) !== 'current')) return 'Candidate ready';
  }
  return phases[task.status];
}

export function canVerifyCandidate(task: Task, project?: Project) {
  return !!project && (project.baseRevision !== task.baseRevision || project.contract.status === 'approved')
    && !!task.candidateRevision && ['review', 'accepted'].includes(task.status);
}
