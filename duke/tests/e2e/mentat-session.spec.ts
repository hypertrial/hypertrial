import { test, expect } from '@playwright/test';
import { snapshot } from '../fixtures/ui';

test('monitors an opted-in session and follows the actual page offsets', async ({ page }) => {
  const pages: string[] = [];
  const methods: string[] = [];
  await page.route('**/api/v1/**', async route => {
    const request = route.request();
    const url = new URL(request.url());
    const path = url.pathname.replace('/api/v1', '');
    methods.push(request.method());
    if (path === '/events') return route.abort();
    if (path === '/session') return route.fulfill({ json: { csrfToken: 'test-token' } });
    if (path === '/state') return route.fulfill({ json: { ...structuredClone(snapshot), mentatSessionMonitoring: true } });
    if (path === '/mentat-session') return route.fulfill({ json: { status: 'available', snapshotId: 'snap', serverId: 'server', storeId: 'store', sessionId: 'session-1', observedAt: 1806080400, expiresAt: 1806080430, revision: 'revision', base: 'base', lifecycle: 'paused', controller: 'unavailable', freshness: 'unknown', counts: { jobs: 3, findings: 0, evidence: 1 } } });
    if (path === '/mentat-session/jobs') {
      const offset = url.searchParams.get('offset'); pages.push(offset!);
      if (url.searchParams.get('snapshot') !== 'snap') return route.fulfill({ status: 400, json: { error: 'wrong snapshot' } });
      if (offset === '0') return route.fulfill({ json: { snapshotId: 'snap', resource: 'jobs', offset: 0, total: 3, nextOffset: 2, omissions: null, items: [{ id: 'job-first', status: 'queued', unavailableFields: ['summary'] }, { id: 'job-second', unavailableFields: [] }] } });
      if (offset === '2') return route.fulfill({ json: { snapshotId: 'snap', resource: 'jobs', offset: 2, total: 3, nextOffset: null, items: [{ id: 'job-last', unavailableFields: [] }] } });
    }
    if (path === '/mentat-session/findings') return route.fulfill({ json: { snapshotId: 'snap', resource: 'findings', offset: 0, total: 0, nextOffset: null, items: [] } });
    if (path === '/mentat-session/evidence') return route.fulfill({ json: { snapshotId: 'snap', resource: 'evidence', offset: 0, total: 1, nextOffset: null, items: [{ id: 'proof-1', status: 'proved', method: 'source-proof', unavailableFields: ['proof qualification details'] }] } });
    return route.fulfill({ status: 400, json: { error: `Unexpected request: ${path}` } });
  });
  await page.goto('/');
  await page.getByRole('link', { name: 'Mentat Session' }).click();
  await expect(page.getByText('Read-only monitoring of the configured session.')).toBeVisible();
  await expect(page.getByLabel('Session summary')).toContainText('session-1');
  await expect(page.getByLabel('Session summary')).toContainText('unavailable');
  await expect(page.getByText('job-first')).toBeVisible();
  await expect(page.getByText('Mentat omitted some information.')).toBeVisible();
  await expect(page.getByText('Unavailable: summary')).toBeVisible();
  await expect(page.getByRole('button', { name: 'Previous' })).toBeDisabled();
  await page.getByRole('button', { name: 'Next', exact: true }).click();
  await expect(page.getByText('job-last')).toBeVisible();
  await expect(page.getByRole('button', { name: 'Next', exact: true })).toBeDisabled();
  await page.getByRole('button', { name: 'Previous' }).click();
  await expect(page.getByText('job-first')).toBeVisible();
  expect(pages.slice(0, 2)).toEqual(['0', '2']);
  await page.getByRole('button', { name: 'Findings 0' }).click();
  await expect(page.getByText('No findings in this snapshot.')).toBeVisible();
  await page.getByRole('button', { name: 'Evidence 1' }).click();
  await expect(page.getByText('Recorded Status')).toBeVisible();
  await expect(page.getByText('Unavailable: proof qualification details')).toBeVisible();
  expect(methods.every(method => method === 'GET')).toBe(true);
});

test('retries a failed reading on the same unexpired snapshot', async ({ page }) => {
  const readings: string[] = [];
  let summaries = 0;
  await page.route('**/api/v1/**', async route => {
    const request = route.request();
    const url = new URL(request.url());
    const path = url.pathname.replace('/api/v1', '');
    if (path === '/events') return route.abort();
    if (path === '/session') return route.fulfill({ json: { csrfToken: 'test-token' } });
    if (path === '/state') return route.fulfill({ json: { ...snapshot, mentatSessionMonitoring: true } });
    if (path === '/mentat-session') {
      summaries++;
      return route.fulfill({ json: { status: 'available', snapshotId: 'same-snapshot', serverId: 'server', storeId: 'store', sessionId: 'session', observedAt: 1806080400, expiresAt: 2806080430, revision: 'revision', base: 'base', lifecycle: 'paused', controller: 'unavailable', freshness: 'current', counts: { jobs: 1, findings: 0, evidence: 0 } } });
    }
    if (path === '/mentat-session/jobs') {
      readings.push(`${request.method()} ${url.searchParams.get('snapshot')} ${url.searchParams.get('offset')}`);
      if (readings.length === 1) return route.fulfill({ status: 503, json: { error: 'Temporary readings failure' } });
      return route.fulfill({ json: { snapshotId: 'same-snapshot', resource: 'jobs', offset: 0, total: 1, nextOffset: null, omissions: 0, items: [{ id: 'recovered-job', status: 'queued', unavailableFields: [] }] } });
    }
    return route.fulfill({ status: 400, json: { error: 'Unexpected request' } });
  });
  await page.goto('/');
  await page.getByRole('link', { name: 'Mentat Session' }).click();
  await expect(page.getByRole('alert')).toContainText('Couldn’t load these readings');
  await page.getByRole('button', { name: 'Retry Readings' }).click();
  await expect(page.getByText('recovered-job')).toBeVisible();
  await expect(page.getByRole('alert')).toBeHidden();
  expect(readings).toEqual(['GET same-snapshot 0', 'GET same-snapshot 0']);
  expect(summaries).toBe(1);
});
