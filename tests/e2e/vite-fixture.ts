import process from 'node:process'
import { test } from '@playwright/test'
import tailwindcss from '@tailwindcss/vite'
import vue from '@vitejs/plugin-vue'
import { createServer } from 'vite'

export function useViteFixture(entry: string, publicDir?: string) {
  let server: Awaited<ReturnType<typeof createServer>>
  test.beforeAll(async () => {
    server = await createServer({
      configFile: false,
      root: process.cwd(),
      publicDir,
      plugins: [vue(), tailwindcss()],
      server: { host: '127.0.0.1', port: 0 },
      logLevel: 'error',
    })
    await server.listen()
  })
  test.afterAll(async () => server?.close())

  return () => `${server.resolvedUrls!.local[0]!}scripts/fixtures/${entry}`
}
