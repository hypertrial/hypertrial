import type { ClaudeClient } from '../../packages/server/src/claude';

// Stands in for the real Claude client: Claude reads as unavailable and no `ant` or SDK call is made.
export const fakeClaude = { inspect: async () => ({ models: [], authenticated: false, sandboxSupported: false, version: 'test', detail: 'Claude is not used by this test.' }) } as unknown as typeof ClaudeClient;
