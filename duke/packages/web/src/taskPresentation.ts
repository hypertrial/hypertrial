import type { Project, Task } from '@hypertrial/contracts';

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

export function evidenceFreshness(task: Task): Task['assurance']['freshness'] {
  const { freshness, revision } = task.assurance;
  if (freshness !== 'current') return freshness;
  if (!revision || !task.candidateRevision) return 'unknown';
  return revision === task.candidateRevision ? 'current' : 'historical';
}

export function canReviewAcceptance(task: Task) {
  const evidence = task.assurance;
  return (task.status === 'review' || task.status === 'accepted')
    && Boolean(task.candidateRevision && evidence.runId)
    && evidence.status === 'pass'
    && evidenceFreshness(task) === 'current'
    && evidence.eligible
    && !evidence.accepted
    && (!evidence.review || evidence.review.status === 'pending');
}

export function canVerifyCandidate(task: Task, project?: Project) {
  return !!project && (project.baseRevision !== task.baseRevision || project.contract.status === 'approved')
    && !!task.candidateRevision && ['review', 'accepted'].includes(task.status);
}
