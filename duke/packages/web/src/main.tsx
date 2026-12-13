import { createRoot } from 'react-dom/client';
import { BrowserRouter } from 'react-router-dom';
import { QueryClient, QueryClientProvider } from '@tanstack/react-query';
import App from './App';
import { setLaunchNonce } from './api';
import './styles.css';
import './home.css';
import './settings.css';
import './audit.css';
import '@fontsource-variable/geist';
import '@fontsource-variable/geist-mono';
import './workspace.css';

// Keep the nonce out of the router and history: it is read once, then the URL is cleared before render.
if (location.pathname === '/launch') {
 setLaunchNonce(new URLSearchParams(location.hash.slice(1)).get('n'));
 history.replaceState(null, '', '/');
}

createRoot(document.getElementById('root')!).render(<QueryClientProvider client={new QueryClient({ defaultOptions: { queries: { retry: 1, refetchOnWindowFocus: true } } })}><BrowserRouter><App/></BrowserRouter></QueryClientProvider>);
