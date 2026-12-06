import vue from '@vitejs/plugin-vue'
import { createServer } from 'vite'
import { expect, it, vi } from 'vitest'
import { createSSRApp, h } from 'vue'
import { renderToString } from 'vue/server-renderer'

it('marks the complete sign-in email as wrappable in a shrinkable Account section', async () => {
  const server = await createServer({
    configFile: false,
    plugins: [vue()],
    optimizeDeps: { noDiscovery: true },
    server: { middlewareMode: true, watch: null },
    appType: 'custom',
  })
  try {
    const { default: AccountMethods } = await server.ssrLoadModule('/apps/web/src/components/AccountMethods.vue')
    const email = 'browser_0123456789abcdef0123456789abcdef@example.test'
    const html = await renderToString(createSSRApp({
      render: () => h(AccountMethods, {
        email,
        embedded: true,
        options: { google: false, github: false, passkeys: false },
        request: vi.fn(),
      }),
    }))

    expect(html).toMatch(/<section class="[^"]*\bmin-w-0\b[^"]*" aria-label="Sign-in methods"/)
    expect(html).toMatch(new RegExp(`<p class="[^"]*\\bwrap-anywhere\\b[^"]*">\\s*${email.replace('.', '\\.')} · Keep at least one sign-in method\\.\\s*</p>`))
  }
  finally {
    await server.close()
  }
})
