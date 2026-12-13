import { useState, type ReactNode } from 'react';
import { useIsMutating } from '@tanstack/react-query';
import type { Settings } from '@hypertrial/contracts';
import { defaultAuditBudget } from '@hypertrial/contracts/constants';
import { parseBudget, type BudgetForm } from './audit-model';
import { useSaveSettings, useWorkspace } from './workspace';
import { ErrorNotice } from './ui';

const limits: [keyof BudgetForm, string][] = [
  ['dollars', 'Dollar Budget'],
  ['wallClockSeconds', 'Time Limit (Seconds)'],
  ['sclRounds', 'Specification Rounds'],
  ['ivlRounds', 'Verification Rounds'],
];

export default function SettingsPage({ children }: { children: ReactNode }) {
  const { settings, review, save } = useWorkspace();
  const defaults = useSaveSettings('defaults');
  // Still protect an in-flight save if Settings was closed and reopened.
  const savingDefaults = useIsMutating({ mutationKey: ['preferences', 'defaults'] }) > 0;
  const budget = settings.auditDefaults ?? defaultAuditBudget;
  const [changes, setChanges] = useState<Partial<BudgetForm>>({});
  const [error, setError] = useState<string>();
  return (
    <div className="page settings-page">
      <h1>Settings</h1>
      <p className="page-description">Preferences and tools on this Mac</p>
      <section className="settings-section">
        <div>
          <h2>Appearance</h2>
          <p>Switch workspaces at any time. Both use the same local audits.</p>
        </div>
        <div className="settings-controls">
          <label>
            Workspace
            <select
              value={review ? 'review' : 'classic'}
              onChange={(e) => save({ workspace: e.target.value as Settings['workspace'] })}
            >
              <option value="review">Review</option>
              <option value="classic">Classic</option>
            </select>
          </label>
          <label>
            Theme
            <select value={settings.theme} onChange={(e) => save({ theme: e.target.value as Settings['theme'] })}>
              <option value="system">System</option>
              <option value="light">Light</option>
              <option value="dark">Dark</option>
            </select>
          </label>
          {review && (
            <label>
              Density
              <select
                value={settings.density ?? 'comfortable'}
                onChange={(e) => save({ density: e.target.value as Settings['density'] })}
              >
                <option value="comfortable">Comfortable</option>
                <option value="compact">Compact</option>
              </select>
            </label>
          )}
        </div>
      </section>
      {review && (
        <section className="settings-section">
          <div>
            <h2>Audit Defaults</h2>
            <p>Starting limits for new audits. Existing budgets stay unchanged.</p>
          </div>
          <form
            onSubmit={(event) => {
              event.preventDefault();
              if (savingDefaults) return;
              const form = Object.fromEntries(
                limits.map(([key]) => [key, changes[key] ?? String(budget[key])])
              ) as unknown as BudgetForm;
              const parsed = parseBudget(form);
              setError(parsed.error);
              if (parsed.budget) {
                defaults.mutate({ auditDefaults: parsed.budget }, { onSuccess: () => setChanges({}) });
              }
            }}
          >
            <div className="form-grid">
              {limits.map(([key, title]) => (
                <label key={key}>
                  {title}
                  <input
                    required
                    disabled={savingDefaults}
                    type="number"
                    step={key === 'dollars' ? '0.01' : '1'}
                    min={key === 'dollars' ? '0.01' : '1'}
                    value={changes[key] ?? budget[key]}
                    onChange={(e) => {
                      defaults.reset();
                      setError(undefined);
                      setChanges({ ...changes, [key]: e.target.value });
                    }}
                  />
                </label>
              ))}
            </div>
            <ErrorNotice error={error ?? defaults.error} />
            <div className="section-actions">
              <button className="button primary" disabled={savingDefaults}>
                Save Defaults
              </button>
              {savingDefaults && <span role="status">Saving defaults…</span>}
              {defaults.isSuccess && <span role="status">Defaults saved.</span>}
            </div>
          </form>
        </section>
      )}
      <section className="this-mac" aria-labelledby="this-mac-title">
        <h2 className="eyebrow" id="this-mac-title">
          <span className="eyebrow-line" />
          {review ? 'Local Environment' : 'This Mac'}
        </h2>
        {children}
      </section>
    </div>
  );
}
