import { lazy, Suspense } from 'react';
import { createRoot } from 'react-dom/client';
import { BrowserRouter } from 'react-router-dom';
import { QueryClient, QueryClientProvider } from '@tanstack/react-query';
import App from './App';
import './styles.css';
import './flight-panel.css';
import './project-panel.css';

const Preview = import.meta.env.DEV && /^\/design-preview(?:\/|$)/.test(location.pathname)
 ? lazy(() => import('./DesignPreview')) : undefined;

createRoot(document.getElementById('root')!).render(<QueryClientProvider client={new QueryClient({ defaultOptions: { queries: { retry: 1, refetchOnWindowFocus: true } } })}><BrowserRouter>{Preview ? <Suspense fallback={<p>Opening Design Preview…</p>}><Preview/></Suspense> : <App/>}</BrowserRouter></QueryClientProvider>);
