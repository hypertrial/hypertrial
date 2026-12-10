import { ClaudeClient } from '../../packages/server/src/claude';

// Runs before every test file. Tests never reach the real `ant` or the Anthropic API: a test that needs Claude
// injects fakeClaude (or spies on ClaudeClient), and anything else fails here instead of running the real probe.
const refuse = async (): Promise<never> => { throw new Error('A test reached the real Claude client. Pass fakeClaude to DukeService or createApp.'); };
ClaudeClient.inspect = refuse;
ClaudeClient.runProbe = refuse;
