import { lstatSync, readFileSync } from 'node:fs';
import { homedir } from 'node:os';
import { dirname, isAbsolute, join } from 'node:path';
import { fileURLToPath } from 'node:url';

// macOS sun_path is 104 bytes including the terminating NUL.
export const SOCKET_PATH_MAX = 103;

export interface DukeConfig {
  pairSha: string;
  port: number;
  mentatSessionFile: string | undefined;
  root: string;
  env: string;
  dataDir: string;
  socket: string;
  log: string;
  origin: string;
  host: string;
  mentatBin: string;
  webDist: string;
}

export const defaultRoot = (home = homedir()) => join(home, 'Library', 'Application Support', 'Hypertrial');

// Validates config.json and derives every path from its directory, which is the root.
export function loadConfig(configPath: string): DukeConfig {
  if (!isAbsolute(configPath)) throw new Error('The config path must be absolute.');
  const uid = process.getuid!();
  const file = lstatSync(configPath), root = dirname(configPath), rootStat = lstatSync(root);
  if (!file.isFile() || file.uid !== uid || (file.mode & 0o077) !== 0) throw new Error(`${configPath} must be a regular file you own, with mode 0600.`);
  if (!rootStat.isDirectory() || rootStat.uid !== uid || (rootStat.mode & 0o777) !== 0o700) throw new Error(`${root} must be a directory you own, with mode 0700.`);

  let parsed: unknown;
  try { parsed = JSON.parse(readFileSync(configPath, 'utf8')); } catch { throw new Error(`${configPath} is not valid JSON.`); }
  const keys = ['schemaVersion', 'pairSha', 'port', 'mentatSessionFile'];
  if (typeof parsed !== 'object' || parsed === null || Array.isArray(parsed) || Object.keys(parsed).some(key => !keys.includes(key))) throw new Error(`${configPath} must be an object with only ${keys.join(', ')}.`);
  const { schemaVersion, pairSha, port, mentatSessionFile } = parsed as Record<string, unknown>;
  if (schemaVersion !== 1) throw new Error('config.json schemaVersion must be 1.');
  if (typeof pairSha !== 'string' || !/^[0-9a-f]{40}$/.test(pairSha)) throw new Error('config.json pairSha must be a full lowercase commit SHA.');
  if (typeof port !== 'number' || !Number.isInteger(port) || port < 1024 || port > 65535) throw new Error('config.json port must be an integer from 1024 to 65535.');
  if (mentatSessionFile !== undefined && (typeof mentatSessionFile !== 'string' || !isAbsolute(mentatSessionFile))) throw new Error('config.json mentatSessionFile must be an absolute path.');

  const socket = join(root, 'run', 'launch.sock');
  if (Buffer.byteLength(socket) > SOCKET_PATH_MAX) throw new Error(`The launch socket path is longer than ${SOCKET_PATH_MAX} bytes: ${socket}`);
  return {
    pairSha, port, mentatSessionFile: mentatSessionFile as string | undefined,
    root, env: join(root, 'env', pairSha), dataDir: join(root, 'data'), socket, log: join(root, 'logs', 'duke.log'),
    origin: `http://127.0.0.1:${port}`, host: `127.0.0.1:${port}`,
    // The same in-tree build as bridge.ts inTreeMentat; bridge.ts imports contracts, which this file must not.
    mentatBin: fileURLToPath(new URL('../../../../.venv/bin/mentat', import.meta.url)),
    webDist: fileURLToPath(new URL('../../web/dist', import.meta.url)),
  };
}
