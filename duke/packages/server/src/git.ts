import { execFile } from 'node:child_process';
import { promisify } from 'node:util';
import { realpath, stat, readFile } from 'node:fs/promises';
import { resolve, basename } from 'node:path';

const exec = promisify(execFile);
const safeEnv = () => ({ PATH: process.env.PATH, HOME: process.env.HOME, TMPDIR: process.env.TMPDIR, LANG: 'en_US.UTF-8', GIT_CONFIG_NOSYSTEM: '1', GIT_CONFIG_GLOBAL: '/dev/null', GIT_TERMINAL_PROMPT: '0' });
async function runGit(repo: string, args: string[]) {
  const { stdout } = await exec('git', ['-c', 'core.hooksPath=/dev/null', '-c', 'core.fsmonitor=false', '-c', 'credential.helper=', '-c', 'core.pager=cat', '-C', repo, ...args], { env: safeEnv(), encoding: 'utf8', timeout: 30000, maxBuffer: 4 * 1024 * 1024 });
  return stdout.trimEnd();
}
export const git = runGit;
// Refuses repositories whose local config or attributes run code or rewrite content, since Duke runs Git on them.
export async function assertSafeRepository(repo: string) {
  const config = await git(repo, ['config', '--local', '--no-includes', '--list']);
  if (/^(?:include(?:if)?\.|filter\.|core\.(?:sshcommand)|diff\..*\.command|merge\..*\.driver|extensions\.worktreeconfig)/im.test(config)) throw new Error('Custom Git filters, includes, helpers or worktree configuration are not supported.');
  const attributes = await git(repo, ['ls-files', '--', '.gitattributes', '**/.gitattributes']);
  for (const path of attributes.split('\n').filter(Boolean)) {
    const file = resolve(repo, path);
    if (!(await realpath(file)).startsWith(repo + '/')) throw new Error('Git attribute file escapes repository');
    if (/\bfilter\s*=/.test(await readFile(file, 'utf8'))) throw new Error('Git clean/smudge filters are not supported.');
  }
}
// The root of a local repository: its path (real, absolute), name, checked-out branch and HEAD commit.
export async function inspectRepository(path: string) {
  const repo = await realpath(path);
  if (!(await stat(repo)).isDirectory()) throw new Error('Choose a repository directory.');
  if (await realpath(await git(repo, ['rev-parse', '--show-toplevel'])) !== repo) throw new Error('Choose the repository root.');
  await assertSafeRepository(repo);
  const ref = await git(repo, ['rev-parse', '--symbolic-full-name', 'HEAD']);
  return { path: repo, name: basename(repo), branch: ref.replace(/^refs\/heads\//, ''), baseRevision: await git(repo, ['rev-parse', '--verify', `${ref}^{commit}`]) };
}
