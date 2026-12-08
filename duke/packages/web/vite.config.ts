import { defineConfig } from 'vite';
import react from '@vitejs/plugin-react';

export default defineConfig(({ command }) => {
  const plugins = [react()];
  if (command === 'build') return { plugins };

  // scripts/dev.mts pins both ports. The server accepts one exact Origin, so the proxy swaps only vite's own Origin.
  const target = 'http://127.0.0.1:4310', viteOrigin = 'http://127.0.0.1:5173';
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
          configure: proxy => proxy.on('proxyReq', request => {
            if (request.getHeader('origin') === viteOrigin) request.setHeader('origin', target);
          }),
        },
      },
    },
  };
});
