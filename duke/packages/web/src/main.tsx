import { lazy, Suspense } from 'react';
import { createRoot } from 'react-dom/client';
import { BrowserRouter } from 'react-router-dom';
import { QueryClient, QueryClientProvider } from '@tanstack/react-query';
import App from './App';
import { setLaunchNonce } from './api';
import './styles.css';
import './flight-panel.css';
import './project-panel.css';

// Keep the nonce out of the router and history: it is read once, then the URL is cleared before render.
if (location.pathname === '/launch') {
 setLaunchNonce(new URLSearchParams(location.hash.slice(1)).get('n'));
 history.replaceState(null, '', '/');
}

const Preview = import.meta.env.DEV && /^\/design-preview(?:\/|$)/.test(location.pathname)
 ? lazy(() => import('./DesignPreview')) : undefined;

createRoot(document.getElementById('root')!).render(<QueryClientProvider client={new QueryClient({ defaultOptions: { queries: { retry: 1, refetchOnWindowFocus: true } } })}><BrowserRouter>{Preview ? <Suspense fallback={<p>Opening Design Preview…</p>}><Preview/></Suspense> : <App/>}</BrowserRouter></QueryClientProvider>);
