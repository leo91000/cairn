import { availableParallelism } from 'node:os'
import { configDefaults, defineConfig } from 'vitest/config'
import { isolateTestCredentials } from './scripts/dev/test-environment.mjs'

isolateTestCredentials()

// These fixtures time real privilege entry, process retirement and publication.
// Keep their short deadlines independent of other test files spawning helpers.
const deadlineTests = [
  'scripts/tests/ci-backend-action-exit.test.mjs',
  'scripts/tests/ci-backend-durable.test.mjs',
  'scripts/tests/native-ci-dependencies.test.mjs',
]

export default defineConfig({
  test: {
    testTimeout: 15000,
    pool: 'forks',
    maxWorkers: Math.min(4, availableParallelism()),
    projects: [
      {
        extends: true,
        test: {
          name: 'default',
          include: ['scripts/tests/**/*.test.{ts,mjs}', 'apps/web/tests/**/*.test.ts'],
          exclude: [...configDefaults.exclude, ...deadlineTests],
        },
      },
      {
        extends: true,
        test: {
          name: 'deadlines',
          include: deadlineTests,
          fileParallelism: false,
          sequence: { groupOrder: 1 },
        },
      },
    ],
  },
})
