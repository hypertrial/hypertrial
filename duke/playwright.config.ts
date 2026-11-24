import { defineConfig } from '@playwright/test';

export default defineConfig({
  testDir: './tests',
  testMatch: '**/*.spec.ts',
  use: { baseURL: 'http://127.0.0.1:5173', browserName: 'chromium' },
  webServer: { command: './node_modules/.bin/vite packages/web --config packages/web/vite.config.ts', url: 'http://127.0.0.1:5173', reuseExistingServer: false, timeout: 60_000 },
});
