import { defineConfig } from 'vite';
import react from '@vitejs/plugin-react';

export default defineConfig(({ command }) => {
  const plugins = [react()];
  if (command === 'build') return { plugins };

  const backendPort = Number(process.env.PORT || 4310);
  if (!Number.isInteger(backendPort) || backendPort < 1 || backendPort > 65535) throw new Error('Invalid PORT');
  // The server accepts one exact Origin, so the proxy sends the backend's origin instead of vite's.
  const target = `http://127.0.0.1:${backendPort}`;
  return {
    plugins,
    server: {
      host: '127.0.0.1',
      strictPort: true,
      port: 5173,
      proxy: {
        '/api': {
          target,
          changeOrigin: true,
          configure: proxy => proxy.on('proxyReq', request => request.setHeader('origin', target)),
        },
      },
    },
  };
});
