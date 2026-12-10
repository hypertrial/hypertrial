import { defineConfig } from 'vitest/config';
export default defineConfig({ test: { setupFiles: ['tests/unit/no-real-claude.setup.ts'], include: ['packages/**/*.test.ts', 'packages/**/*.test.tsx', 'tests/unit/**/*.test.ts'], testTimeout: 30000, maxWorkers: 2 } });
