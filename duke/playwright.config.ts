import { defineConfig } from '@playwright/test';

const port = Number(process.env.COCKPIT_TEST_PORT ?? 5173);
if (!Number.isInteger(port) || port < 1024 || port > 65535) throw new Error('COCKPIT_TEST_PORT must be a TCP port between 1024 and 65535.');
const origin = `http://127.0.0.1:${port}`;

export default defineConfig({
  testDir: './tests',
  testMatch: '**/*.spec.ts',
  use: { baseURL: origin, browserName: 'chromium' },
  webServer: { command: `./packages/web/node_modules/.bin/vite packages/web --config packages/web/vite.config.ts --host 127.0.0.1 --port ${port} --strictPort`, url: origin, reuseExistingServer: false, timeout: 60_000 },
});
