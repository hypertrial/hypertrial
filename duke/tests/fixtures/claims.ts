import type { Page } from '@playwright/test';
import { claudeSignedIn, ex } from './audit';
import { project, snapshot , needsEmpty } from './ui';

// Browser contract doubles for the Claims Spec and the Notion token, built from the wire examples (tests/fixtures/duke-bridge-v2.json).
// Duke's HTTP responses are reshaped from them; the request bodies the browser sends are recorded unchanged.
type Json = Record<string, any>;

const digest = 'contract-digest';
// The project is approved, so the Project Rules page mounts ClaimsSpec inside its Details; readiness is current, so the baseline controls stay quiet.
export const claimsProject: Json = { ...project, contract: { ...project.contract, status: 'approved', digest, claims: [] } };
export const notionPage: string = ex.claimsCheckRequest.params.notion;
export const contractPath = '/projects/p1?view=rules';
// Fake tokens in the `ntn_` and `secret_` shapes the route accepts. Duke shows only the last four characters.
export const notionTokens = { first: 'ntn_' + 'Fx7q'.repeat(6), second: 'secret_' + 'Zk3p'.repeat(6) };

// The Project Rules page's render result with the page Duke saved for it. Tests patch the fields they vary.
export const claimsWith = (fields: Json = {}): Json => ({ ...ex.claimsRenderResult, base: project.baseRevision, page: notionPage, ...fields });

export interface ClaimsMock {
  // GET /projects/p1/claims: the render result plus the saved page.
  claims: Json;
  // The project's contract summary: an error still mounts the Claims Spec, whose render reads the committed copy.
  contract: Json;
  notionToken: Json;
  apiKey: Json;
  theme: 'light' | 'dark';
  // The token PUT is refused with the bridge's invalid-token message, as Duke answers a malformed token.
  refuseToken: boolean;
  // The receipt fields each operation settles with: `{ status: 'completed', result }` or `{ status: 'failed', error }`.
  settled: Json;
  // Polls that report an operation as running before it settles.
  running: number;
  // GET /operations/:id requests served.
  polls: number;
  bodies: { method: string; path: string; body?: Json }[];
}

// Live mock: a test changes `settled`, `claims` or `notionToken` between steps, as the server would after an operation.
export async function mockClaims(page: Page, patch: Partial<ClaimsMock> = {}): Promise<ClaimsMock> {
  const mock: ClaimsMock = {
    claims: claimsWith(), contract: claimsProject.contract, notionToken: ex.notionTokenSet, apiKey: { set: true, last4: '0001' }, theme: 'dark', refuseToken: false,
    settled: { status: 'completed', result: ex.claimsResultInSync }, running: 0, polls: 0, bodies: [], ...patch,
  };
  const operations = new Map<string, { kind: string; polls: number }>();
  await page.route('**/api/v1/**', async route => {
    const request = route.request();
    const method = request.method();
    const path = new URL(request.url()).pathname.replace('/api/v1', '');
    const body = request.postData() ? request.postDataJSON() : undefined;
    if (path.endsWith('/events')) return route.abort();
    if (path === '/needs') return route.fulfill({ json: needsEmpty });
    if (path === '/session') return route.fulfill({ json: { csrfToken: 'test-token' } });
    if (method !== 'GET') mock.bodies.push({ method, path, body });
    if (path === '/state') return route.fulfill({ json: { ...snapshot, projects: [{ ...claimsProject, contract: mock.contract }], tasks: [], settings: { ...snapshot.settings, theme: mock.theme } } });
    if (path === '/system') return route.fulfill({ json: { apiKey: mock.apiKey, claude: claudeSignedIn, notionToken: mock.notionToken, queue: { length: 0 } } });
    if (path === `/projects/${project.id}/readiness`) return route.fulfill({ json: { status: 'ready', base: project.baseRevision, digest, detail: 'Mentat is available.' } });
    if (path === `/projects/${project.id}/claims`) return route.fulfill({ json: mock.claims });
    const start = /^\/projects\/p1\/claims\/(check|publish)$/.exec(path);
    if (start && method === 'POST') {
      const operationId = `claims-${operations.size + 1}`;
      operations.set(operationId, { kind: `claims.${start[1]}`, polls: 0 });
      return route.fulfill({ status: 202, json: { operationId } });
    }
    if (path.startsWith('/operations/')) {
      const operationId = decodeURIComponent(path.slice('/operations/'.length));
      const operation = operations.get(operationId);
      if (!operation) return route.fulfill({ status: 404, json: { error: 'Unknown operation' } });
      mock.polls++;
      operation.polls++;
      const receipt = { operationId, kind: operation.kind, ...(operation.polls <= mock.running ? { status: 'running' } : mock.settled) };
      return route.fulfill({ json: receipt });
    }
    // Duke answers with the token's status only, never the token.
    if (path === '/settings/notion-token') {
      if (method === 'DELETE') mock.notionToken = ex.notionTokenCleared;
      else if (mock.refuseToken) return route.fulfill({ status: 400, json: { error: ex.notionTokenInvalidError.error.message } });
      else mock.notionToken = { set: true, last4: body.token.slice(-4) };
      return route.fulfill({ json: mock.notionToken });
    }
    return route.fulfill({ status: 404, json: { error: `Unexpected request: ${method} ${path}` } });
  });
  return mock;
}
