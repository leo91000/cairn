import { readFileSync } from 'node:fs'
import vm from 'node:vm'
import ts from 'typescript'
import {
  expect,
  it,
  onTestFinished,
  vi,
} from 'vitest'
import * as vue from 'vue'
import { compileScript, parse } from 'vue/compiler-sfc'
import * as accounts from '../../../packages/contracts/accounts'
import * as agentAccess from '../src/agent-access'
import * as agentPageMeta from '../src/agent-page-meta'
import * as agentUse from '../src/agent-use'
import * as discardNavigation from '../src/discard-navigation'
import * as navigationFocus from '../src/navigation-focus'
import * as pluginGrants from '../src/plugin-grants'
import * as stickySaveBar from '../src/sticky-save-bar'

// Execute the actual page setup and save path without mounting its unrelated presentation.
// API calls are observed at the generated-client boundary; draft/computed logic stays real.
function pageSetup(preview: Record<string, unknown> = {}, modules: Record<string, any> = {}) {
  const source = readFileSync(new URL('../src/views/AgentPage.vue', import.meta.url), 'utf8')
  const script = compileScript(parse(source).descriptor, { id: 'agent-page-test' }).content
  const code = ts.transpileModule(script, {
    compilerOptions: { module: ts.ModuleKind.CommonJS, target: ts.ScriptTarget.ES2022 },
  }).outputText
  const original = {
    ...agentAccess.newAgentDraft(),
    id: 'agent',
    name: 'Agent',
    revision: 'r1',
    createdAt: 0,
  }
  const profileRequests: any[] = []
  const grantRequests: any[] = []
  const previewAgent = vi.fn(async () => ({ runs: { queued: 0, running: 0 }, delegations: [], ...preview }))
  const state = {
    projects: [],
    skills: [],
    mcps: [],
    workspaceLoaded: true,
    installationRole: 'owner',
  }
  const imports: Record<string, any> = {
    'vue': {
      ...vue,
      onMounted() {},
      onBeforeUnmount() {},
      watch() {},
    },
    'vue-router': { useRoute: () => ({ params: { id: original.id }, query: {} }), useRouter: () => ({}), onBeforeRouteLeave() {} },
    '../agent-access': agentAccess,
    '../agent-page-meta': agentPageMeta,
    '../plugin-grants': pluginGrants,
    '../agent-use': agentUse,
    '../analytics': { analytics: { track() {} } },
    '../discard-navigation': discardNavigation,
    '../navigation-focus': navigationFocus,
    '../shortcuts': { useSaveShortcut() {} },
    '../sticky-save-bar': stickySaveBar,
    // The owner's member list is not part of these save paths.
    '../agent-people': {
      useAgentPeople: () => ({
        rows: vue.ref([{ known: true, allowed: true, email: 'ada@example.test' }]),
        count: vue.ref(0),
        loaded: vue.ref(true),
        error: vue.ref(''),
        load: async () => {},
      }),
    },
    '../api': {
      api: {},
      state,
      ApiError: class extends Error {},
      refresh: async () => {},
      notify() {},
    },
    '../resourceSave': { useResourceSave: () => ({ pendingCreation: vue.ref(false) }) },
    '../ui': { buttonVariants: {}, buttonSizes: {} },
    ...modules,
  }
  const exports: any = {}
  vm.runInNewContext(code, {
    exports,
    structuredClone,
    require: (path: string) => {
      if (imports[path])
        return imports[path]
      if (path.endsWith('/replaceAgent')) {
        return {
          replaceAgent: vi.fn(async (_api, body) => {
            profileRequests.push(body)
            return JSON.parse(JSON.stringify({ ...original, ...body.settings, revision: 'r2' }))
          }),
        }
      }

      if (path.endsWith('/previewAgent'))
        return { previewAgent }

      if (path.endsWith('/replaceAgentPluginGrants')) {
        return {
          replaceAgentPluginGrants: vi.fn(async (_api, body) => {
            grantRequests.push(body)
            return JSON.parse(JSON.stringify({ ...body, revision: 'r3' }))
          }),
        }
      }

      return {}
    },
  })
  const scope = vue.effectScope()
  onTestFinished(() => scope.stop())
  const page = scope.run(() => exports.default.setup({}, { expose() {} }))
  page.agent.value = original
  page.saved.value = agentAccess.draftOf(original as any)
  page.draft.value = agentAccess.draftOf(original as any)
  page.loaded.value = true
  return {
    page,
    profileRequests,
    grantRequests,
    previewAgent,
  }
}

it('keeps the previous suspension badge if the post-save advisory preview fails', async () => {
  const { page, previewAgent } = pageSetup({ delegations: [{ id: 'bot', suspended: true }] })
  page.catalog.value.connections = [{ id: 'bot', agentId: 'agent' }]
  await page.loadSuspension()
  expect(page.suspended.value).toEqual(['bot'])

  previewAgent.mockRejectedValueOnce(new Error('Preview unavailable'))
  page.draft.value.name = 'Edited'
  await page.commit([])
  await vue.nextTick()
  expect(previewAgent).toHaveBeenCalledTimes(2)
  expect(page.suspended.value).toEqual(['bot'])
})

const claudeFallback = {
  provider: 'claude' as const,
  model: 'opus',
  reasoning: '',
  speed: '',
}

it('saves a new fallback only once its coding agent is connected', async () => {
  const catalog = { connected: false }
  const checkConnection = vi.fn(async () => {})
  const claude = { catalog, checkConnection, connection: { failed: false } }
  const { page, profileRequests } = pageSetup({}, {
    '../models': { modelCatalogs: { claude } },
    '../../../../packages/contracts/accounts': accounts,
  })
  page.draft.value.fallback = claudeFallback
  await page.commit([])
  expect(page.serverError.value).toContain('or choose another coding agent.')
  expect(profileRequests).toHaveLength(0)

  catalog.connected = true
  await page.commit([])
  expect(profileRequests).toHaveLength(1)
  expect(profileRequests[0].settings.fallback).toEqual(claudeFallback)

  // Saved, it stays through a disconnection.
  catalog.connected = false
  page.draft.value.name = 'Edited'
  await page.commit([])
  expect(profileRequests).toHaveLength(2)
})

it('checks a fallback added after an unconfirmed creation once the agent is recovered', async () => {
  const catalog = { connected: false }
  const claude = { catalog, checkConnection: async () => {}, connection: { failed: false } }
  const created = {
    ...agentAccess.newAgentDraft(),
    id: 'agent',
    name: 'Agent',
    revision: 'r1',
    createdAt: 0,
  }
  const savedId = vue.ref('')
  const { page, profileRequests } = pageSetup({}, {
    '../models': { modelCatalogs: { claude } },
    '../../../../packages/contracts/accounts': accounts,
    'vue-router': { useRoute: () => ({ params: { id: 'new' }, query: {} }), useRouter: () => ({}), onBeforeRouteLeave() {} },
    '../resourceSave': {
      useResourceSave: () => ({
        savedId,
        pendingCreation: vue.ref(true),
        async save({ onCreated, update }: any) {
          onCreated(created)
          savedId.value = created.id
          return update(created.id)
        },
      }),
    },
  })
  page.draft.value.fallback = claudeFallback
  await page.commit([])
  expect(page.serverError.value).toContain('or choose another coding agent.')
  expect(page.agent.value.id).toBe('agent')
  expect(profileRequests).toHaveLength(0)
})

it('removes the fallback a recovered creation still has', () => {
  const { page } = pageSetup()
  expect(page.body().settings.fallback).toBeUndefined()
  page.agent.value = { ...page.agent.value, fallback: claudeFallback }
  expect(page.body().settings.fallback).toMatchObject({ provider: null })
})

it('ignores a late suspension preview from before the latest save', async () => {
  const { page, previewAgent } = pageSetup({ delegations: [{ id: 'bot', suspended: true }] })
  page.catalog.value.connections = [{ id: 'bot', agentId: 'agent' }]
  const earlier = Promise.withResolvers<Awaited<ReturnType<typeof previewAgent>>>()
  previewAgent.mockReturnValueOnce(earlier.promise)
  const pending = page.loadSuspension()
  page.draft.value.name = 'Edited'
  await page.commit([])
  await vue.nextTick()
  expect(page.suspended.value).toEqual(['bot'])

  earlier.resolve({ runs: { queued: 0, running: 0 }, delegations: [] })
  await pending
  expect(page.suspended.value).toEqual(['bot'])
})

it.each([false, true])('grant-only save sends profile review only for an explicit reapproval (%s)', async (checked) => {
  const { page, profileRequests, grantRequests } = pageSetup()
  page.grants.value = { grants: [{ instanceId: 'one', access: { type: 'full' } }], runCredentialInstances: [] }
  await page.commit(checked ? ['previously-suspended-bot'] : [])
  expect(profileRequests).toHaveLength(checked ? 1 : 0)
  if (checked) {
    expect(profileRequests[0]).toMatchObject({
      agentId: 'agent',
      revision: 'r1',
      settings: { plugins: [] },
      review: { reapproveDelegations: ['previously-suspended-bot'] },
    })
  }

  expect(page.serverError.value).toBe('')
  expect(grantRequests).toHaveLength(1)
  expect(grantRequests[0].revision).toBe(checked ? 'r2' : 'r1')
})

it('reviews a grant-only addition with the people it reaches', async () => {
  const { page, profileRequests, grantRequests } = pageSetup()
  page.grants.value = { grants: [{ instanceId: 'one', access: { type: 'full' } }], runCredentialInstances: [] }
  await page.requestSave()
  expect(page.review.value.lines.map((line: any) => line.kind)).toEqual(['secret', 'audience'])
  expect(page.review.value.lines[1].text).toContain('Installation owner, ada@example.test')
  expect(page.review.value.lines[0]).toMatchObject({ title: 'Plugin · Removed instance', change: 'No access → Full access' })
  expect(profileRequests).toHaveLength(0)
  expect(grantRequests).toHaveLength(0)
})

it('offers a bot stopped by an earlier change for reapproval, even when only grants change', async () => {
  const bot = {
    instanceId: 'bot',
    name: 'Support bot',
    suspended: true,
    alreadySuspended: true,
  }
  const { page } = pageSetup({ delegations: [bot] })
  page.grants.value = { grants: [{ instanceId: 'one', access: { type: 'full' } }], runCredentialInstances: [] }
  await page.requestSave()
  expect(page.review.value.delegations).toEqual([bot])
})

it('warns for selected disabled/unavailable instances and drops warnings after local revocation', () => {
  const { page } = pageSetup()
  page.catalog.value = {
    packages: [{
      id: 'notes',
      status: 'active',
      manifest: {
        id: 'notes',
        name: 'Notes',
        agentAccess: {},
        instructions: 'Read notes.',
      },
    }],
    connections: [
      {
        id: 'disabled',
        pluginId: 'notes',
        name: 'Disabled notes',
        enabled: false,
        status: { state: 'ready' },
      },
      {
        id: 'unavailable',
        pluginId: 'missing',
        name: 'Missing notes',
        enabled: true,
        status: { state: 'ready' },
      },
    ],
  }
  page.grants.value = {
    grants: ['disabled', 'unavailable'].map(instanceId => ({ instanceId, access: { type: 'selected', contributions: [{ kind: 'instructions', name: '', resources: [] }] } })),
    runCredentialInstances: [],
  }
  expect(page.issues.value.filter((issue: any) => issue.section === 'plugins').map((issue: any) => issue.text)).toEqual([
    expect.stringContaining('is disabled'),
    expect.stringContaining('is unavailable'),
  ])
  // The profile compatibility projection is full-only and must stay out of presentation logic.
  expect(page.body().settings.plugins).toEqual([])
  page.draft.value.plugins = ['disabled']
  page.grants.value = { grants: [], runCredentialInstances: [] }
  expect(page.issues.value.filter((issue: any) => issue.section === 'plugins')).toEqual([])
  expect(page.body().settings.plugins).toEqual(['disabled'])
})
