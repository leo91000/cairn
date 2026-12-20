import vue from '@vitejs/plugin-vue'
import { createServer } from 'vite'
import { expect, it, vi } from 'vitest'
import { createSSRApp, h } from 'vue'
import { renderToString } from 'vue/server-renderer'

it('renders a collapsed summary without computing individual step previews', async () => {
  const server = await createServer({
    configFile: false,
    plugins: [vue()],
    optimizeDeps: { noDiscovery: true },
    server: { middlewareMode: true, watch: null },
    appType: 'custom',
  })
  try {
    const actions = (await server.ssrLoadModule('/apps/web/src/components/AgentActions.vue')).default
    const preview = vi.fn(() => 'preview')
    const artifacts = Array.from({ length: 65 }, (_, i) => ({
      id: String(i),
      kind: 'command',
      status: 'done',
      get command() { return preview() },
    }))
    const app = createSSRApp({ render: () => h(actions, { artifacts, active: true }) })
    expect(await renderToString(app)).toContain('Ran 65 commands')
    expect(preview).not.toHaveBeenCalled()
  }
  finally {
    await server.close()
  }
}, 30_000)
