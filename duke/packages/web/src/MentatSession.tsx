import { useEffect, useState } from 'react';
import { useQuery } from '@tanstack/react-query';
import { request, RequestError } from './api';
import type { MentatResource, MentatSession as MentatSessionData, MentatSessionPage } from '@hypertrial/contracts';

type Resource = MentatResource;
type Available = Extract<MentatSessionData, {status:'available'}>;
const resources: Resource[] = ['jobs', 'findings', 'evidence'];
const name = (value: Resource) => value[0].toUpperCase() + value.slice(1);
const timestamp = (seconds: number) => new Date(seconds * 1000).toLocaleString();

export default function MentatSession() {
 const session = useQuery({queryKey:['mentat-session', 'summary'], queryFn:()=>request<MentatSessionData>('/mentat-session'), refetchInterval:5000, refetchIntervalInBackground:false, retry:false});
 return <div className="page mentat-page"><h1>Mentat Session</h1><p className="page-description">Read-only monitoring of the configured session.</p>
 {session.isError && <p className="mentat-warning" role="alert">Couldn’t refresh the session. {session.data ? 'Displayed readings may be stale.' : 'Try again when the service is available.'}</p>}
 {!session.data && !session.isError && <p className="mentat-message">Loading session…</p>}
 {session.data && session.data.status !== 'available' && <div className="quiet-state mentat-state"><div><strong>{session.data.status === 'not-configured' ? 'Session Not Configured' : 'Session Unavailable'}</strong><p>{session.data.detail}</p></div></div>}
 {session.data?.status === 'available' && <SessionView key={JSON.stringify([session.data.serverId, session.data.storeId, session.data.sessionId])} session={session.data} refresh={()=>void session.refetch()}/>}
 </div>;
}

function SessionView({session,refresh}:{session:Available;refresh:()=>void}) {
 const [resource,setResource] = useState<Resource>('jobs');
 const [offsets,setOffsets] = useState([0]);
 const [pinnedSnapshot,setPinnedSnapshot] = useState<string>();
 const offset = offsets[offsets.length - 1];
 const snapshot = pinnedSnapshot ?? session.snapshotId;
 const page = useQuery({queryKey:['mentat-session',snapshot,resource,offset], queryFn:()=>request<MentatSessionPage>(`/mentat-session/${resource}?snapshot=${encodeURIComponent(snapshot)}&offset=${offset}`), retry:false});
 const expired = page.error instanceof RequestError && page.error.status === 409;
 useEffect(()=>{if(expired) {setOffsets([0]); setPinnedSnapshot(undefined); refresh();}}, [expired]);
 const select = (next:Resource) => {setResource(next);setOffsets([0]);setPinnedSnapshot(undefined);};
 return <><section className="mentat-summary" aria-label="Session summary"><div><span>Session</span><strong>{session.sessionId ?? 'Unavailable'}</strong></div><div><span>Revision</span><code>{session.revision ?? 'Unavailable'}</code></div><div><span>Base</span><code>{session.base ?? 'Unavailable'}</code></div><div><span>Lifecycle</span><strong>{session.lifecycle}</strong></div><div><span>Controller</span><strong>{session.controller}</strong></div><div><span>Freshness</span><strong>{session.freshness}</strong></div><div><span>Observed</span><strong>{timestamp(session.observedAt)}</strong></div></section>
 <section className="content-section"><div className="section-heading"><div><h2>Session Activity</h2><p>Readings from the same session snapshot.</p></div></div><div className="mentat-tabs" aria-label="Session resources">{resources.map(value=><button key={value} className={resource === value ? 'active' : ''} aria-pressed={resource === value} onClick={()=>select(value)}>{name(value)} <span>{session.counts[value]}</span></button>)}</div>
 {page.isLoading && <p className="mentat-message">Loading {resource}…</p>}
 {page.isError && <p className="mentat-warning" role="alert">
  {expired ? 'The snapshot expired or changed. Refreshing the session…' : 'Couldn’t load these readings.'}{' '}
  {expired
   ? <button className="text-button" onClick={refresh}>Refresh Session</button>
   : <button className="text-button" disabled={page.isFetching} onClick={() => void page.refetch()}>Retry Readings</button>}
 </p>}
 {page.data && !page.isError && <><div className="mentat-list">{page.data.items.map(item=><article className="mentat-row" key={item.id}><strong>{item.id}</strong>{item.summary && <p>{item.summary}</p>}<dl>{(['status','freshness','role','loop','severity','method','reason'] as const).map(field=>item[field] != null && <div key={field}><dt>{resource === 'evidence' && field === 'status' ? 'Recorded Status' : ({status:'Status',freshness:'Freshness',role:'Role',loop:'Loop',severity:'Severity',method:'Method',reason:'Reason'} as const)[field]}</dt><dd>{item[field]}</dd></div>)}</dl>{item.unavailableFields.length > 0 && <p>Unavailable: {item.unavailableFields.join(', ')}</p>}</article>)}</div>{page.data.items.length === 0 && <p className="mentat-message">No {resource} in this snapshot.</p>}{page.data.omissions === null && <p className="mentat-message">Mentat omitted some information.</p>}{typeof page.data.omissions === 'number' && page.data.omissions > 0 && <p className="mentat-message">{page.data.omissions} {resource} omitted from this snapshot.</p>}<div className="mentat-paging"><span>{page.data.total ? `${page.data.offset + 1}–${page.data.offset + page.data.items.length} of ${page.data.total}` : '0 results'}</span><button className="button secondary" disabled={offsets.length === 1} onClick={()=>{if(offsets.length === 2) setPinnedSnapshot(undefined);setOffsets(previous=>previous.slice(0,-1));}}>Previous</button><button className="button secondary" disabled={page.data.nextOffset == null} onClick={()=>{setPinnedSnapshot(snapshot);setOffsets(previous=>[...previous,page.data!.nextOffset!]);}}>Next</button></div></>}
 </section></>;
}
