import type { SuspectedDefect } from '@hypertrial/contracts';

// Disagreements between the code and a document that no run settled: questions for a person, never counted as bugs.
export default function SuspectedDefects({ items }: { items: SuspectedDefect[] }) {
  if (!items.length) return null;
  return (
    <details className="rw-suspected" open>
      <summary>Suspected Defect, Not Reproduced · {items.length}</summary>
      <p>The code and a document disagree here, and no run settled it. These are questions for you, not bugs.</p>
      {items.map((item) => (
        <div key={item.question} className="rw-finding">
          <p>{item.question}</p>
          <dl className="rw-facts">
            <div>
              <dt>Sources</dt>
              <dd>
                {item.sources.map((source) => (
                  <code key={`${source.path}:${source.lines}`}>
                    {source.path}
                    {source.lines && `:${source.lines[0]}-${source.lines[1]}`}{' '}
                  </code>
                ))}
              </dd>
            </div>
            <div>
              <dt>Not Reproduced Because</dt>
              <dd>{item.reasons.join('; ')}</dd>
            </div>
          </dl>
        </div>
      ))}
    </details>
  );
}
