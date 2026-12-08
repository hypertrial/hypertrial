import { existsSync, mkdtempSync, realpathSync, rmSync, symlinkSync, unlinkSync } from 'node:fs';
import { homedir } from 'node:os';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';

// Read at import, before any test changes HOME. The runner's Colima profile and Docker context live under it.
const realHome = homedir();
const RUNNER_STATE = ['.colima', '.docker'];

// The in-tree Mentat with the Keychain and Notion faked (tests/fixtures/fake-keychain-notion). Every Docker integration test
// runs the bridge through it, so no test reaches the real /usr/bin/security. It reads its fakes from HOME, so use it inside enterTempHome.
export const fakeMentat = fileURLToPath(new URL('../fixtures/fake-keychain-notion/mentat', import.meta.url));

// Points HOME at a fresh temporary home, so Mentat's per-user queue stays out of the real ~/Library. The root is under
// /tmp because macOS caps unix socket paths at 104 bytes. The bridge child's env is fixed to HOME, so the runner state
// is linked in from the real home. The returned function unlinks those links, removes the home, and restores HOME.
export function enterTempHome(): () => void {
  const saved = process.env.HOME;
  const root = realpathSync(mkdtempSync('/tmp/duke-home-'));
  for (const name of RUNNER_STATE) if (existsSync(join(realHome, name))) symlinkSync(join(realHome, name), join(root, name));
  process.env.HOME = root;
  return () => {
    // Unlink first, so rmSync never reaches the real Colima profile or Docker context through a link.
    for (const name of RUNNER_STATE) { try { unlinkSync(join(root, name)); } catch { /* not linked */ } }
    rmSync(root, { recursive: true, force: true });
    if (saved === undefined) delete process.env.HOME; else process.env.HOME = saved;
  };
}
