import {
  expect,
  it,
  onTestFinished,
  vi,
} from 'vitest'
import { effectScope, nextTick } from 'vue'
import * as api from '../src/api'
import * as deviceSignIn from '../src/device-sign-in'
import * as display from '../src/plugin-agent-display'
import * as fields from '../src/plugin-form-values'
import * as helpers from '../src/plugin-generic-helpers'
import * as setup from '../src/plugin-setup'
import * as plugins from '../src/plugins'
import { setupComponent } from './setup-component'

vi.mock('../src/api', () => ({
  api: vi.fn().mockResolvedValue({ agentId: 'editor', grants: [] }),
  listKnown: () => true,
  state: { installationRole: 'owner', agents: [{ id: 'editor', name: 'Editor' }] },
}))

const imports = {
  'vue-router': { useRoute: () => ({ params: { id: 'example' } }) },
  '../api': api,
  '../device-sign-in': deviceSignIn,
  '../navigation-focus': { useSteadyFocus() {}, useRecoveredFocus() {} },
  '../plugin-agent-display': display,
  '../plugin-form-values': fields,
  '../plugin-generic-helpers': helpers,
  '../plugin-setup': setup,
  '../plugins': plugins,
  '../space-status': { shareSpaceRead() {} },
}

function editor(pluginCommand = vi.fn()) {
  const scope = effectScope()
  onTestFinished(() => scope.stop())
  const page = scope.run(() => setupComponent('views/PluginGeneric.vue', {
    ...imports,
    '../plugin-management': { pluginCommand },
  }, { globals: { setTimeout, clearTimeout, navigator: { clipboard: { writeText: vi.fn() } } } }))
  page.catalog.value.packages = [{
    id: 'example',
    manifest: {
      capabilities: [],
      agentAccess: {},
      settings: [{ key: 'feature', type: 'boolean', default: true }],
    },
    setup: { steps: [{ kind: 'settings', shared: true, settings: ['feature'] }] },
  }]
  return page
}

it('keeps the first shared setting default and respects an explicit false from a source', () => {
  const page = editor()
  page.edit(null)
  expect(page.values.value.feature).toBe(true)
  page.catalog.value.connections = [{ pluginId: 'example', id: 'source', settings: { feature: false } }]
  page.edit(null)
  expect(page.values.value.feature).toBe(false)
})

it('only marks the current device code copied', async () => {
  const page = editor()
  page.signIn.flow.value = { id: 'one', userCode: 'first' }
  await page.copyCode()
  expect(page.copied.value).toBe(true)
  page.signIn.flow.value = null
  page.signIn.flow.value = { id: 'two', userCode: 'second' }
  expect(page.copied.value).toBe(false)
})

it('keeps saving blocked when the previous answer arrives during the next debounce', async () => {
  vi.useFakeTimers()
  onTestFinished(() => {
    vi.useRealTimers()
  })
  const previous = Promise.withResolvers<unknown>()
  const command = vi.fn().mockReturnValueOnce(previous.promise).mockResolvedValue({ form: { values: {} } })
  const page = editor(command)
  page.manifest.value.instanceForm = true
  page.edit(null)
  page.form.value.token = 'new'
  page.typed()
  previous.resolve({ form: { values: { feature: false } } })
  await vi.advanceTimersByTimeAsync(499)
  expect(page.completing.value).toBe(true)
  expect(page.values.value.feature).toBe(true)
  await vi.advanceTimersByTimeAsync(1)
  expect(command.mock.lastCall?.[0].data.token).toBe('new')
  expect(page.completing.value).toBe(false)
})

it('names selected-only agents on the instance and counts them once across the package', async () => {
  vi.mocked(api.api).mockResolvedValue({
    agentId: 'editor',
    grants: ['one', 'two'].map(instanceId => ({ instanceId, access: { type: 'selected' } })),
  })
  const page = editor()
  const connection = {
    id: 'one',
    pluginId: 'example',
    agentIds: [],
    requests: [],
  }
  page.catalog.value.connections = [connection, { ...connection, id: 'two', agentIds: ['other'] }]
  const scope = effectScope()
  onTestFinished(() => scope.stop())
  const catalog = scope.run(() => setupComponent('views/Plugins.vue', {
    ...imports,
    '../space-status': { usePluginCatalog: () => ({ catalog: page.catalog }) },
  }))
  await nextTick()
  await vi.waitFor(() => expect(page.agentNames(connection)).toEqual(['Editor']))
  expect(catalog.cards.value[0].meta).toContain('2 agents authorized')
  expect(connection.agentIds).toEqual([])
})

it.each(['approve', 'activate'])('announces the submitted version after %s', async (operation) => {
  const notify = vi.fn()
  const versions = ['1', '2'].map(version => ({ version, manifest: { name: 'Example' } }))
  const review = setupComponent('components/PluginReview.vue', {
    '../api': { notify },
    '../navigation-focus': { keepFocusOn() {} },
    '../../../../packages/contracts/generated/approvePluginPackage': { approvePluginPackage: vi.fn() },
    '../../../../packages/contracts/generated/activatePluginPackage': { activatePluginPackage: vi.fn() },
  }, { props: { entry: { versions } }, globals: { document: {} } })
  const pending = review.act(operation)
  review.selected.value = '1'
  await pending
  expect(notify).toHaveBeenCalledWith('Example 2 is active')
})
