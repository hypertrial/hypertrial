import { defineConfig } from 'vitest/config';
export default defineConfig({ test: { include: ['packages/**/*.test.ts', 'packages/**/*.test.tsx', 'tests/unit/**/*.test.ts'], setupFiles: ['tests/setup-identity.ts'], testTimeout: 30000, maxWorkers: 2 } });
