import { expect, it, vi } from 'vitest'
import { createSSRApp, h } from 'vue'
import { renderToString } from 'vue/server-renderer'
import { createSsrServer } from './ssr-fixture'

it('marks the complete sign-in email as wrappable in a shrinkable Account section', async () => {
  const server = await createSsrServer()
  try {
    const { default: AccountMethods } = await server.ssrLoadModule('/apps/web/src/components/AccountMethods.vue')
    const { default: SettingsRow } = await server.ssrLoadModule('/apps/web/src/components/SettingsRow.vue')
    const email = 'browser_0123456789abcdef0123456789abcdef@example.test'
    const html = await renderToString(createSSRApp({
      render: () => h(AccountMethods, {
        email,
        embedded: true,
        options: { google: false, github: false, passkeys: false },
        request: vi.fn(),
      }),
    }))

    expect(html).toMatch(/<div id="sign-in" class="[^"]*\bmin-w-0\b[^>]*>(?:<!--.*?-->)*<section class="[^"]*\bmin-w-0\b/)

    // The address is on a row of the list, which only a signed-in account fills.
    const row = await renderToString(createSSRApp({ render: () => h(SettingsRow, { label: 'Email', detail: email }) }))
    expect(row).toMatch(new RegExp(`<p class="[^"]*\\bwrap-anywhere\\b[^"]*">\\s*${email.replace('.', '\\.')}\\s*</p>`))
  }
  finally {
    await server.close()
  }
})
