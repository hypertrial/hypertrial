import { execFile } from 'node:child_process';
import { promisify } from 'node:util';
import { mkdir, realpath, stat, readdir, readFile } from 'node:fs/promises';
import { join, resolve, basename } from 'node:path';

const exec = promisify(execFile);
const safeEnv = () => ({ PATH: process.env.PATH, HOME: process.env.HOME, TMPDIR: process.env.TMPDIR, LANG: 'en_US.UTF-8', GIT_CONFIG_NOSYSTEM: '1', GIT_CONFIG_GLOBAL: '/dev/null', GIT_TERMINAL_PROMPT: '0', GIT_AUTHOR_NAME: 'Hypertrial Cockpit', GIT_AUTHOR_EMAIL: 'cockpit@localhost', GIT_COMMITTER_NAME: 'Hypertrial Cockpit', GIT_COMMITTER_EMAIL: 'cockpit@localhost' });
async function runGit(repo: string, args: string[], env: NodeJS.ProcessEnv) {
  const { stdout } = await exec('git', ['-c', 'core.hooksPath=/dev/null', '-c', 'core.fsmonitor=false', '-c', 'credential.helper=', '-c', 'commit.gpgsign=false', '-c', 'core.pager=cat', '-C', repo, ...args], { env, encoding: 'utf8', timeout: 30000, maxBuffer: 4 * 1024 * 1024 });
  return stdout.trimEnd();
}
export function git(repo: string, ...args: string[]) {
  return runGit(repo, args, safeEnv());
}
export function readLocalGitBlob(repo: string, object: string) {
  return runGit(repo, ['--no-replace-objects', 'cat-file', 'blob', object], {
    ...safeEnv(), GIT_NO_LAZY_FETCH: '1', GIT_ALLOW_PROTOCOL: '',
  });
}
export async function assertSafeRepository(repo: string) {
  const config = await git(repo, 'config', '--local', '--no-includes', '--list');
  if (/^(?:include(?:if)?\.|filter\.|core\.(?:sshcommand)|diff\..*\.command|merge\..*\.driver|extensions\.worktreeconfig)/im.test(config)) throw new Error('Custom Git filters, includes, helpers or worktree configuration require external review and are not supported in v0.1.');
  const attributes = await git(repo, 'ls-files', '--', '.gitattributes', '**/.gitattributes');
  for (const path of attributes.split('\n').filter(Boolean)) {
    const file = resolve(repo, path);
    if (!(await realpath(file)).startsWith(repo + '/')) throw new Error('Git attribute file escapes repository');
    if (/\bfilter\s*=/.test(await readFile(file, 'utf8'))) throw new Error('Git clean/smudge filters are not supported for automatic candidate capture.');
  }
  if ((await git(repo, 'ls-files', '--stage')).split('\n').some(line => line.startsWith('160000 '))) throw new Error('Submodules are not supported for v0.1 candidate capture.');
}
export async function inspectRepository(path: string) {
  const repo = await realpath(path);
  if (!(await stat(repo)).isDirectory()) throw new Error('Choose a repository directory.');
  if (await realpath(await git(repo, 'rev-parse', '--show-toplevel')) !== repo) throw new Error('Choose the repository root.');
  await assertSafeRepository(repo);
  const ref = await git(repo, 'rev-parse', '--symbolic-full-name', 'HEAD');
  return { path: repo, name: basename(repo), branch: ref.replace(/^refs\/heads\//, ''), baseRevision: await git(repo, 'rev-parse', '--verify', `${ref}^{commit}`) };
}
export async function advancedBranchBase(repo: string, branch: string, base: string) {
  if (branch === 'HEAD') return base;
  const env = { ...safeEnv(), GIT_NO_LAZY_FETCH: '1', GIT_ALLOW_PROTOCOL: '' };
  const local = (...args: string[]) => runGit(repo, ['--no-replace-objects', ...args], env);
  try {
    if (await realpath(repo) !== repo || await realpath(await local('rev-parse', '--show-toplevel')) !== repo) return base;
    const tip = await local('rev-parse', '--verify', `refs/heads/${branch}^{commit}`);
    if (tip !== base) await local('merge-base', '--is-ancestor', base, tip);
    return tip;
  } catch {
    return base;
  }
}
async function validateWorktree(repo: string, base: string, path: string, id: string) {
  if (await realpath(repo) !== repo || await realpath(await git(repo, 'rev-parse', '--show-toplevel')) !== repo || await realpath(path) !== path || await realpath(await git(path, 'rev-parse', '--show-toplevel')) !== path) throw new Error('Task workspace path changed; inspect it before recovery.');
  const registered = (await git(repo, 'worktree', 'list', '--porcelain', '-z')).split('\0');
  const common = await realpath(await git(repo, 'rev-parse', '--path-format=absolute', '--git-common-dir'));
  if (!registered.includes(`worktree ${path}`) || await realpath(await git(path, 'rev-parse', '--path-format=absolute', '--git-common-dir')) !== common || await git(path, 'symbolic-ref', '--quiet', '--short', 'HEAD') !== `cockpit/${id}`) throw new Error('The preserved workspace does not match this task’s registered Git identity. Inspect it with your Git tools before recovery.');
  await assertSafeRepository(path);
  try { await git(path, 'merge-base', '--is-ancestor', base, 'HEAD'); }
  catch { throw new Error('The preserved workspace no longer descends from this task’s base. Inspect it before recovery.'); }
}
export async function createWorktree(repo: string, base: string, dataDir: string, id: string) {
  if (!/^[a-f0-9]{40,64}$/.test(base)) throw new Error('An immutable base revision is required.');
  const parent = join(dataDir, 'workspaces'); await mkdir(parent, { recursive: true, mode: 0o700 });
  const path = join(parent, id); const branch = `cockpit/${id}`;
  await assertSafeRepository(repo);
  let exists = false;
  try { const actual = await realpath(path); if (actual !== path) throw new Error('Task workspace path changed; inspect it before recovery.'); exists = true; }
  catch (error) { if ((error as NodeJS.ErrnoException).code !== 'ENOENT') throw error; }
  if (exists) {
    await validateWorktree(repo, base, path, id);
    return { path, branch };
  }
  if (await git(repo, 'branch', '--list', branch)) throw new Error('The task branch exists without its registered workspace. Inspect and repair it with your Git tools before recovery.');
  await git(repo, 'worktree', 'add', '-b', branch, path, base);
  return { path, branch };
}
async function readRef(repo: string, ref: string): Promise<string | undefined> {
  try { return await git(repo, 'rev-parse', '--verify', '--quiet', ref); }
  catch (error) { if ((error as {code?:number}).code === 1) return undefined; throw error; }
}
async function pinCandidate(repo: string, taskId: string, revision: string) {
  const ref = `refs/cockpit/tasks/${taskId}/${revision}`, existing = await readRef(repo, ref);
  if (existing === revision) return;
  if (existing) throw new Error('Checkpoint reference identity changed; inspect it before recovery.');
  try { await git(repo, 'update-ref', ref, revision, '0'.repeat(revision.length)); }
  catch (error) { if (await readRef(repo, ref) !== revision) throw error; }
}
export async function recoverCheckpoint(repo: string, base: string, dataDir: string, taskId: string, previousRevision?: string, intent?: {head:string}) {
  const path = join(dataDir, 'workspaces', taskId);
  try { await realpath(path); } catch (error) { if ((error as NodeJS.ErrnoException).code === 'ENOENT') { if (intent) throw new Error('Checkpoint workspace is missing. Restore and inspect it before recovery.'); return undefined; } throw error; }
  const previous = previousRevision ?? base;
  await validateWorktree(repo, previous, path, taskId);
  const revision = await git(path, 'rev-parse', 'HEAD^{commit}');
  if (intent && !/^[a-f0-9]{40,64}$/.test(intent.head)) throw new Error('Checkpoint intent is invalid; inspect it before recovery.');
  if (revision === previous && (!intent || revision === intent.head)) return undefined;
  const metadata = (await git(path, 'show', '-s', '--format=%s%n%an%n%ae%n%cn%n%ce%n%P', revision)).split('\n');
  const expected = [`Cockpit checkpoint ${taskId}`, 'Hypertrial Cockpit', 'cockpit@localhost', 'Hypertrial Cockpit', 'cockpit@localhost'];
  const owned = expected.every((value, index) => metadata[index] === value);
  const proven = intent ? metadata[5] === intent.head : await readRef(repo, `refs/cockpit/tasks/${taskId}/${revision}`) === revision;
  if (!owned || !proven) throw new Error('Workspace HEAD is not a proven Cockpit checkpoint. Inspect and preserve it with your Git tools before recovery.');
  await pinCandidate(repo, taskId, revision);
  return revision;
}
export async function captureCandidate(repo: string, worktree: string, taskId: string, previousRevision: string, expectedHead: string) {
  if (!/^[a-f0-9]{40,64}$/.test(previousRevision) || !/^[a-f0-9]{40,64}$/.test(expectedHead)) throw new Error('Immutable checkpoint revisions are required.');
  await validateWorktree(repo, previousRevision, worktree, taskId);
  if (await git(worktree, 'rev-parse', 'HEAD^{commit}') !== expectedHead) throw new Error('Workspace HEAD changed during checkpoint capture. Inspect it before recovery.');
  const changes = await git(worktree, 'status', '--porcelain', '--untracked-files=all');
  if (!changes && expectedHead === previousRevision) {
    await validateWorktree(repo, previousRevision, worktree, taskId);
    if (await git(worktree, 'rev-parse', 'HEAD^{commit}') !== expectedHead) throw new Error('Workspace HEAD changed during checkpoint capture. Inspect it before recovery.');
    return undefined;
  }
  if (changes) await git(worktree, 'add', '--all', '--', '.');
  await validateWorktree(repo, previousRevision, worktree, taskId);
  if (await git(worktree, 'rev-parse', 'HEAD^{commit}') !== expectedHead) throw new Error('Workspace HEAD changed during checkpoint capture. Inspect it before recovery.');
  // Checkpoint commits are local to the task branch; hooks and signing never execute here.
  await git(worktree, 'commit', '--no-verify', ...(changes ? [] : ['--allow-empty']), '-m', `Cockpit checkpoint ${taskId}`);
  const revision = await git(worktree, 'rev-parse', 'HEAD^{commit}');
  await validateWorktree(repo, previousRevision, worktree, taskId);
  const metadata = (await git(worktree, 'show', '-s', '--format=%s%n%an%n%ae%n%cn%n%ce%n%P', revision)).split('\n');
  const expected = [`Cockpit checkpoint ${taskId}`, 'Hypertrial Cockpit', 'cockpit@localhost', 'Hypertrial Cockpit', 'cockpit@localhost', expectedHead];
  if (await git(worktree, 'rev-parse', 'HEAD^{commit}') !== revision || !expected.every((value, index) => metadata[index] === value)) throw new Error('Checkpoint identity changed during capture. Inspect it before recovery.');
  await pinCandidate(repo, taskId, revision);
  return revision;
}
export async function candidateDiff(repo: string, base: string, candidate?: string, worktree?: string) {
  const localDiff = (root: string, ...args: string[]) => runGit(root, ['--no-replace-objects', 'diff', '--no-ext-diff', '--no-textconv', ...args, '--'], {...safeEnv(), GIT_NO_LAZY_FETCH:'1', GIT_ALLOW_PROTOCOL:''});
  try { return candidate ? await localDiff(repo, base, candidate) : worktree ? await localDiff(worktree, base) : ''; }
  catch { return 'Diff is unavailable or exceeds the 4 MiB display limit. Inspect the preserved worktree with your Git tools.'; }
}
