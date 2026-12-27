import {
  afterAll,
  expect,
  it,
  vi,
} from 'vitest'
import { createSSRApp, h } from 'vue'
import { renderToString } from 'vue/server-renderer'
import { stepArtifacts } from '../src/activity'

import { createSsrServer } from './ssr-fixture'

const server = await createSsrServer()
afterAll(() => server.close())

it('renders a collapsed summary without computing individual step previews', async () => {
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
}, 30_000)

it('previews a file named Command and counts increment and decrement lines inside a diff hunk', async () => {
  const card = (await server.ssrLoadModule('/apps/web/src/components/ActivityArtifactCard.vue')).default
  const diff = '--- a/Command\n+++ b/Command\n@@ -1 +1,2 @@\n---i\n+++i\n+++ j\n---\ta/next\n+++\tb/next'
  const [artifact] = stepArtifacts([{
    id: 1,
    chatId: 'chat',
    createdAt: 1,
    type: 'item.completed',
    text: '',
    payload: { item: { id: 'edit', type: 'file_change', changes: [{ path: 'Command', diff }] } },
  }])
  const app = createSSRApp({ render: () => h(card, { artifact, expanded: true, active: false }) })
  const html = await renderToString(app)
  expect(html).toContain('aria-label="Copy Command"')
  expect(html).toContain('>+2<')
  expect(html).toContain('>−1<')
}, 30_000)
