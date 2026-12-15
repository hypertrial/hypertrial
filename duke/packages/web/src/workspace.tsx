import { createContext, useContext, useEffect, useRef, useState, type CSSProperties, type ReactNode } from 'react';
import { useMutation, useMutationState, useQuery, useQueryClient } from '@tanstack/react-query';
import type { ReviewProgress, Settings, Snapshot } from '@hypertrial/contracts';
import { PanelLeft, X } from 'lucide-react';
import { getReviewProgress, getSourceExcerpt, patch, updateReviewProgress, type ReviewKind, type ReviewUpdate } from './api';
import { exampleLabels, heldKindLabels, sourceLabel, type Assumption, type Example, type HeldItem } from './audit-model';
import { ErrorNotice } from './ui';

interface Workspace {
  settings: Settings;
  review: boolean;
  save: (change: Partial<Settings>) => void;
  ask: (context: string) => void;
}
export const WorkspaceContext = createContext<Workspace>({
  settings: { theme: 'system' },
  review: false,
  save: () => {},
  ask: () => {},
});
// Older profiles have no workspace field. Keep an explicit rollback choice.
export const reviewEnabled = (settings: Settings) => settings.workspace !== 'classic';
export const useWorkspace = () => useContext(WorkspaceContext);

// Serialize writes to the same settings record, but keep each form's result independent.
export function useSaveSettings(group: 'appearance' | 'defaults') {
  const client = useQueryClient();
  return useMutation({
    scope: { id: 'preferences' },
    mutationKey: ['preferences', group],
    mutationFn: (change: Partial<Settings>) => patch<Settings>('/settings', change),
    onSuccess: async (next) => {
      await client.cancelQueries({ queryKey: ['state'] });
      client.setQueryData<Snapshot>(['state'], (state) => state && { ...state, settings: { ...state.settings, ...next } });
      await client.invalidateQueries({ queryKey: ['state'] });
    },
  });
}

export function WorkspaceProvider({ settings, children }: { settings: Settings; children: ReactNode }) {
  const save = useSaveSettings('appearance');
  return (
    <WorkspaceContext.Provider
      value={{
        review: reviewEnabled(settings),
        settings,
        ask: () => {},
        save: save.mutate,
      }}
    >
      <ErrorNotice error={save.error} />
      {children}
    </WorkspaceContext.Provider>
  );
}

// Apply queued edits over the last acknowledged response. A slow write must
// never overwrite a later choice, even after switching audits and coming back.
function withUpdate(current: ReviewProgress, change: ReviewUpdate): ReviewProgress {
  if ('selected' in change) return { ...current, selected: change.selected };
  const reviewed = new Set(current.reviewed);
  if (change.reviewed) reviewed.add(change.item);
  else reviewed.delete(change.item);
  return { ...current, reviewed: [...reviewed] };
}
export function useReviewProgress(id: string, kind: ReviewKind, digest: string) {
  const client = useQueryClient();
  const key = ['review-progress', id, kind, digest];
  const query = useQuery({ queryKey: key, queryFn: () => getReviewProgress(id, kind, digest), enabled: !!digest });
  const update = useMutation({
    mutationKey: key,
    scope: { id: JSON.stringify(key) },
    mutationFn: (change: ReviewUpdate) => updateReviewProgress(id, kind, digest, change),
    onSuccess: async (value) => {
      await client.cancelQueries({ queryKey: key });
      client.setQueryData(key, value);
    },
  });
  const pending = useMutationState({
    filters: { mutationKey: key, status: 'pending' },
    select: (mutation) => mutation.state.variables as ReviewUpdate,
  });
  const current = pending.reduce(withUpdate, query.data ?? { selected: null, reviewed: [] });
  return {
    ...current,
    error: query.error ?? update.error,
    select: (selected: string) => {
      if (selected !== current.selected) update.mutate({ selected });
    },
    toggle: (item: string) => update.mutate({ item, reviewed: !current.reviewed.includes(item) }),
  };
}

export function Resizer({
  side,
  value,
  resize,
}: {
  side: 'navigationWidth' | 'inspectorWidth';
  value: number;
  resize: (width: number) => void;
}) {
  const { save } = useWorkspace();
  const start = useRef({ x: 0, width: 0 });
  const direction = side === 'navigationWidth' ? 1 : -1;
  const min = direction === 1 ? 180 : 280;
  const max = direction === 1 ? 500 : 640;
  const clamp = (width: number) => Math.round(Math.max(min, Math.min(max, width)));
  const distance = (x: number) => clamp(start.current.width + (x - start.current.x) * direction);
  const commit = (width: number) => {
    resize(width);
    save({ [side]: width });
  };
  return (
    <div
      role="separator"
      aria-label={direction === 1 ? 'Review navigation width' : 'Chat width'}
      tabIndex={0}
      aria-valuemin={min}
      aria-valuemax={max}
      aria-valuenow={value}
      aria-orientation="vertical"
      className="workspace-resize"
      onPointerDown={(event) => {
        start.current = { x: event.clientX, width: value };
        event.currentTarget.setPointerCapture(event.pointerId);
      }}
      onPointerMove={(event) => {
        if (event.currentTarget.hasPointerCapture(event.pointerId)) resize(distance(event.clientX));
      }}
      onPointerUp={(event) => {
        if (event.currentTarget.hasPointerCapture(event.pointerId)) commit(distance(event.clientX));
      }}
      onPointerCancel={() => resize(start.current.width)}
      onKeyDown={(event) => {
        if (!['ArrowLeft', 'ArrowRight', 'Home', 'End'].includes(event.key)) return;
        event.preventDefault();
        commit(
          event.key === 'Home'
            ? min
            : event.key === 'End'
              ? max
              : clamp(value + (event.key === 'ArrowLeft' ? -16 : 16) * direction)
        );
      }}
    />
  );
}

export function ReviewLayout({
  title,
  nav,
  children,
  actions,
}: {
  title: ReactNode;
  nav: ReactNode;
  children: ReactNode;
  actions?: ReactNode;
}) {
  const { settings } = useWorkspace();
  const [width, setWidth] = useState(settings.navigationWidth ?? 284);
  const [collapsed, setCollapsed] = useState(false);
  const reading = useRef<HTMLDivElement>(null);
  const list = useRef<HTMLElement>(null);
  function openSelection() {
    const target = reading.current;
    if (!target) return;
    if (target.getBoundingClientRect().top < 55 || target.getBoundingClientRect().top > window.innerHeight * 0.42) {
      target.scrollIntoView({ block: 'start' });
    }
    target.focus({ preventScroll: true });
  }
  return (
    <div className="review-frame">
      <div className="review-split" data-collapsed={collapsed} style={{ '--review-nav': width + 'px' } as CSSProperties}>
        <div className="review-rail">
          <div className="review-rail-head">
            {!collapsed && <h3>{title}</h3>}
            <button className="text-button rail-toggle" aria-expanded={!collapsed} onClick={() => setCollapsed(!collapsed)}>
              <PanelLeft size={16} />
              {collapsed ? 'Show List' : 'Hide List'}
            </button>
          </div>
          {!collapsed && (
            <nav
              aria-label="Review items"
              ref={list}
              onClick={(event) => {
                if ((event.target as Element).closest('button[data-review-item]')) requestAnimationFrame(openSelection);
              }}
            >
              {nav}
            </nav>
          )}
        </div>
        {!collapsed && <Resizer side="navigationWidth" value={width} resize={setWidth} />}
        <div className="review-detail">
          <div ref={reading} tabIndex={-1} className="review-reading">
            {!collapsed && (
              <button
                className="text-button back-to-list"
                onClick={() => {
                  const item =
                    list.current?.querySelector<HTMLElement>('button[aria-current="true"]') ??
                    list.current?.querySelector('input');
                  item?.scrollIntoView({ block: 'center' });
                  item?.focus({ preventScroll: true });
                }}
              >
                Back to List
              </button>
            )}
            {children}
          </div>
          {actions && <div className="review-actions">{actions}</div>}
        </div>
      </div>
    </div>
  );
}

interface Citation {
  auditId: string;
  digest: string;
  path: string;
  lines: number[] | null;
}
export function SourcePreview({ autoOpen = false, ...props }: Citation & { autoOpen?: boolean }) {
  const [open, setOpen] = useState(autoOpen);
  return (
    <div className="source-preview">
      <button className="text-button" aria-expanded={open} onClick={() => setOpen(!open)}>
        {open && <X size={15} />}
        {open ? 'Close Source' : 'View Pinned Source'}
      </button>
      {open && <Excerpt key={JSON.stringify(props)} {...props} />}
    </div>
  );
}
// A claim's examples, each as its kind, then its starting condition, action and result.
export function ExampleList({ examples }: { examples: Example[] }) {
  return (
    <ul className="claim-examples">
      {examples.map((example, index) => (
        <li key={index}>
          <strong>{exampleLabels[example.kind]}</strong>
          <dl>
            <dt>Start</dt>
            <dd>{example.start}</dd>
            <dt>Action</dt>
            <dd>{example.action}</dd>
            <dt>Result</dt>
            <dd>{example.result}</dd>
          </dl>
        </li>
      ))}
    </ul>
  );
}
// A held item's facts: its kind, its question, what the answer would change, an example, the claims it affects and its sources.
export function HeldFacts({ item }: { item: HeldItem }) {
  return (
    <>
      <span className="kind">{heldKindLabels[item.kind]}</span>
      <p className="held-question">{item.question}</p>
      <p className="claim-meta">Consequence: {item.consequence}</p>
      {item.example && <p className="claim-meta">Example: {item.example}</p>}
      <small>Affects {item.affectedClaimIds.length ? item.affectedClaimIds.join(', ') : 'no claims'}</small>
      {item.sources.length > 0 && <p className="claim-meta">Sources: {item.sources.map((source, index) => <span key={index}>{index > 0 && ', '}{sourceLabel(source)}</span>)}</p>}
    </>
  );
}
// The assumptions of a version: each with the reason it is reasonable, where it applies and what would invalidate it.
export function AssumptionList({ assumptions, edit, remove, pending = false }: { assumptions: Assumption[]; edit?: (assumption: Assumption) => void; remove?: (assumption: Assumption) => void; pending?: boolean }) {
  return (
    <ul>
      {assumptions.map(assumption => (
        <li key={assumption.id}>
          <code>{assumption.id}</code> <small>Version {assumption.version}</small>
          <p>{assumption.text}</p>
          <dl>
            <dt>Justification</dt>
            <dd>{assumption.justification}</dd>
            <dt>Scope</dt>
            <dd>{assumption.scope}</dd>
            <dt>Invalidated When</dt>
            <dd>{assumption.invalidatedWhen}</dd>
            <dt>Depends On</dt>
            <dd>{assumption.dependsOn.length ? assumption.dependsOn.join(', ') : 'None'}</dd>
          </dl>
          {(edit || remove) && <div className="claim-actions">
            {edit && <button className="button ghost" disabled={pending} aria-label={`Edit Assumption ${assumption.id}`} onClick={() => edit(assumption)}>Edit</button>}
            {remove && <button className="button ghost" disabled={pending} aria-label={`Remove Assumption ${assumption.id}`} onClick={() => remove(assumption)}>Remove</button>}
          </div>}
        </li>
      ))}
    </ul>
  );
}
function Excerpt({ auditId, digest, path, lines }: Citation) {
  const begin = lines?.[0] ?? 1;
  const [first, setFirst] = useState(begin);
  // Whole-file citations do not carry a line count. Probe a single line first
  // so even very short files stay inside the bridge's exact range checks.
  const length = useQuery({
    queryKey: ['length', auditId, digest, path],
    enabled: !lines,
    queryFn: () => getSourceExcerpt(auditId, digest, path, 1, 1),
    staleTime: Infinity,
    retry: false,
  });
  const end = lines?.[1] ?? length.data?.total ?? 0;
  const last = Math.min(end, first + 199);
  const query = useQuery({
    queryKey: ['excerpt', auditId, digest, path, first, last],
    enabled: last >= first,
    queryFn: () => getSourceExcerpt(auditId, digest, path, first, last),
    staleTime: Infinity,
    retry: false,
  });
  if (query.error || length.error)
    return <p role="status">Pinned source unavailable. The citation may be outside the saved scope or line range.</p>;
  if (!query.data) return <p role="status">Reading pinned source…</p>;
  return (
    <div>
      <p>
        <code>{path}</code> · {first}–{last} of {query.data.total} lines · <code>{query.data.revision.slice(0, 7)}</code>
      </p>
      <pre tabIndex={0} aria-label="Cited source">
        <code>
          {query.data.text
            .replace(/\n$/, '')
            .split('\n')
            .map((line, i) => (
              <span className="source-line" key={first + i}>
                <span aria-hidden="true">{first + i}</span>
                {line}
              </span>
            ))}
        </code>
      </pre>
      {first > begin && (
        <button className="text-button" onClick={() => setFirst(first - 200)}>
          Previous Lines
        </button>
      )}
      {last < end && (
        <button className="text-button" onClick={() => setFirst(last + 1)}>
          Next Lines
        </button>
      )}
    </div>
  );
}
