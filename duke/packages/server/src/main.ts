import { serve } from '@hono/node-server';
import { dirname, join } from 'node:path';
import { loadConfig } from './config.js';
import { createApp } from './index.js';
import { listenLaunchSocket, type LaunchSocket } from './launch-socket.js';

// `main.ts <config.json>`: the entry scripts/open.mts starts. The launcher signs the browser in through the launch socket.
async function main(configPath: string | undefined) {
  if (!configPath) throw new Error('Usage: main.ts <config.json>');
  const config = loadConfig(configPath);
  // Refuses here when another Duke holds the data directory.
  const instance = createApp({ dataDir: config.dataDir, origin: config.origin, host: config.host, coreBin: config.coreBin });
  let server: ReturnType<typeof serve> | undefined, launch: LaunchSocket | undefined;
  // Stops the bridge (and the runner it owns) before the HTTP server goes away.
  const shutdown = async () => { await instance.close(); const running = server; if (running) await new Promise<void>(resolve => running.close(() => resolve())); };
  // The socket closes and unlinks before the process exits, even when shutdown fails; the failure sets the exit code.
  const stop = async () => {
    try { await shutdown(); } catch (error) { console.error(`Duke shutdown failed: ${(error as Error).message}`); process.exitCode = 1; }
    await launch?.close();
    process.exit();
  };
  try {
    await new Promise<void>((resolve, reject) => {
      server = serve({ fetch: instance.app.fetch, hostname: '127.0.0.1', port: config.port }, () => resolve());
      server.once('error', reject);
    });
    launch = await listenLaunchSocket({
      path: config.socket, python: join(dirname(config.coreBin), 'python'),
      control: { issueNonce: () => instance.sessions.issueNonce(), shutdown: stop },
    });
  } catch (error) {
    await shutdown();
    throw error;
  }
  process.on('SIGINT', () => void stop());
  process.on('SIGTERM', () => void stop());
}

main(process.argv[2]).catch(error => {
  console.error(`Duke startup failed: ${(error as Error).message}`);
  process.exitCode = 1;
});
