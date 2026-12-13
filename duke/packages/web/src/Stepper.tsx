import type { AuditDetail } from '@hypertrial/contracts';
import { Check } from 'lucide-react';
import { auditStages, stageLabels, type StageMark } from './audit-model';

const markWords: Record<StageMark, string> = { done: 'done', current: 'current', stopped: 'stopped here', todo: 'not started' };

// The six stages of an audit. The current stage, or the one a stopped audit stopped at, carries aria-current.
// The compact variant drops the visible labels for Home's rows; every stage keeps its name for screen readers.
export default function Stepper({ audit, compact = false }: { audit: Pick<AuditDetail, 'status' | 'meter' | 'events' | 'preparing'>; compact?: boolean }) {
  const marks = auditStages(audit);
  return <ol className={compact ? 'stepper stepper-compact' : 'stepper'} aria-label="Audit stages">
    {stageLabels.map((label, index) => {
      const mark = marks[index];
      return <li key={label} className={`stage stage-${mark}`} aria-current={mark === 'current' || mark === 'stopped' ? 'step' : undefined}>
        <span className="stage-dot" aria-hidden="true">{mark === 'done' ? <Check size={12}/> : index + 1}</span>
        {compact ? <span className="visually-hidden">{label}, {markWords[mark]}</span> : <>
          <span className="stage-label">{label}</span>
          <span className="visually-hidden">, {markWords[mark]}</span>
        </>}
      </li>;
    })}
  </ol>;
}
