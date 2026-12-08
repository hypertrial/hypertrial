import { spawnSync } from 'node:child_process';
import { fileURLToPath } from 'node:url';
import { afterEach, expect, test, vi } from 'vitest';
import { resolveConfig } from 'vite';
import playwrightConfig from '../../playwright.config';

afterEach(() => vi.unstubAllEnvs());

test('the documented Playwright launcher can run the workspace Vite executable', () => {
  const launcher = playwrightConfig.webServer;
  if (!launcher || Array.isArray(launcher)) throw new Error('Expected one Playwright web server');
  const [executable] = launcher.command.split(' ');
  const result = spawnSync(executable, ['--version'], {
    cwd: fileURLToPath(new URL('../../', import.meta.url)),
    encoding: 'utf8',
    timeout: 5000,
  });
  expect(result.error).toBeUndefined();
  expect(result.status).toBe(0);
  expect(result.stdout).toMatch(/vite\//);
});

test('the development proxy targets the dev server port and ignores PORT', async () => {
  vi.stubEnv('PORT', '4321');
  const config = await resolveConfig({
    configFile: fileURLToPath(new URL('./vite.config.ts', import.meta.url)),
  }, 'serve');
  expect(config.server.proxy?.['/api']).toMatchObject({ target: 'http://127.0.0.1:4310' });
});
