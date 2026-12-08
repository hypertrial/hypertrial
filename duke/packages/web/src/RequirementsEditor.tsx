// Requirements section of the Scope form. Controlled: `requirements` are the owner rows and `onChange` receives the whole
// list. Obligation rows and Unknown rows are read-only. Limits follow the contract: 64 requirements, 1000 characters each.
// `unknownAreas` are the areas nothing covers yet, and `componentPaths` feed the Source select.
import { useRef } from 'react';
import type { ScopeRequirement } from '@hypertrial/contracts';
import './scope-assist.css';

type Area = ScopeRequirement['area'];
type Origin = ScopeRequirement['origin'];
const areaLabels: Record<Area, string> = { product: 'Product', functional: 'Functional', nonfunctional: 'Nonfunctional', architecture: 'Architecture', 'data-api': 'Data API', acceptance: 'Acceptance' };
const originLabels: Record<Origin, string> = { intended: 'Intended', observed: 'Observed', inferred: 'Inferred', uncertain: 'Uncertain' };
const maxRequirements = 64;
const maxStatement = 1000;

export interface RequirementsEditorProps {
  obligations: { id: string; statement: string }[];
  requirements: ScopeRequirement[];
  unknownAreas: Area[];
  componentPaths: string[];
  onChange: (requirements: ScopeRequirement[]) => void;
}

// A source is optional; an empty choice removes the key so the form stays strict-JSON clean.
function withSource(item: ScopeRequirement, source: string): ScopeRequirement {
  const { source: _previous, ...rest } = item;
  return source ? { ...rest, source } : rest;
}

export function RequirementsEditor({ obligations, requirements, unknownAreas, componentPaths, onChange }: RequirementsEditorProps) {
  const addButton = useRef<HTMLButtonElement>(null);
  const full = requirements.length >= maxRequirements;
  const update = (index: number, change: (item: ScopeRequirement) => ScopeRequirement) => onChange(requirements.map((item, position) => position === index ? change(item) : item));
  // Focus moves to Add Requirement so keyboard users keep their place after a row disappears.
  const remove = (index: number) => {
    onChange(requirements.filter((_, position) => position !== index));
    addButton.current?.focus();
  };
  return <fieldset className="requirements-editor">
    <legend>Requirements</legend>
    <p className="scope-hint">Obligation requirements are read-only. Add owner requirements for stated non-functional, data or acceptance needs.</p>
    {obligations.map(item => <div key={item.id} className="requirement-readonly">
      <span className="requirement-label">From Obligation <code>{item.id}</code></span>
      <p>{item.statement}</p>
    </div>)}
    {requirements.map((item, index) => <fieldset key={index} className="requirement-row">
      <legend>Requirement {index + 1}</legend>
      <div className="requirement-fields">
        <label className="requirement-field"><span className="field-label">Area</span>
          <select value={item.area} onChange={event => update(index, current => ({ ...current, area: event.target.value as Area }))}>
            {Object.entries(areaLabels).map(([value, label]) => <option key={value} value={value}>{label}</option>)}
          </select>
        </label>
        <label className="requirement-field"><span className="field-label">Origin</span>
          <select value={item.origin} onChange={event => update(index, current => ({ ...current, origin: event.target.value as Origin }))}>
            {Object.entries(originLabels).map(([value, label]) => <option key={value} value={value}>{label}</option>)}
          </select>
        </label>
        <label className="requirement-field"><span className="field-label">Source</span>
          <select value={item.source ?? ''} onChange={event => update(index, current => withSource(current, event.target.value))}>
            <option value="">No Source</option>
            {[...new Set([...componentPaths, ...(item.source ? [item.source] : [])])].map(path => <option key={path} value={path}>{path}</option>)}
          </select>
        </label>
      </div>
      <label className="requirement-field"><span className="field-label">Statement</span>
        <textarea required maxLength={maxStatement} rows={3} value={item.statement} onChange={event => update(index, current => ({ ...current, statement: event.target.value }))}/>
        <small className="scope-hint">{[...item.statement].length} of {maxStatement} characters</small>
      </label>
      <div className="section-actions">
        <button type="button" className="button secondary" aria-label={`Remove Requirement ${index + 1}`} onClick={() => remove(index)}>Remove</button>
      </div>
    </fieldset>)}
    {requirements.length === 0 && <p className="scope-hint">No owner requirements yet. Add one, or save the scope with none.</p>}
    {unknownAreas.map(area => <div key={area} className="requirement-readonly">
      <span className="requirement-label">{areaLabels[area]}</span>
      <span className="status"><span className="status-dot"/>Unknown</span>
      <p>No obligation or requirement covers this area yet. Add a requirement for it, or save the scope with it Unknown.</p>
    </div>)}
    <div className="section-actions">
      <button type="button" ref={addButton} className="button secondary" disabled={full} onClick={() => onChange([...requirements, { area: 'functional', origin: 'intended', statement: '' }])}>Add Requirement</button>
      {full && <small className="scope-hint">Mentat accepts at most {maxRequirements} requirements. Remove one before adding another.</small>}
    </div>
  </fieldset>;
}
