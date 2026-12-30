import {
  afterEach,
  beforeEach,
  describe,
  expect,
  it,
  vi,
} from 'vitest'

const request = vi.hoisted(() => vi.fn())
const FixtureApiError = vi.hoisted(() => class extends Error {
  constructor(message: string, readonly status: number) {
    super(message)
  }
})
vi.mock('../src/api', async () => {
  const { reactive } = await import('vue')
  return { api: request, ApiError: FixtureApiError, state: reactive({ installationId: 'fixture-installation' }) }
})

beforeEach(async () => {
  vi.resetModules()
  const { state } = await import('../src/api')
  state.installationId = 'fixture-installation'
  request.mockReset()
  const values = new Map<string, string>()
  vi.stubGlobal('localStorage', {
    getItem: (key: string) => values.get(key) ?? null,
    setItem: (key: string, value: string) => values.set(key, value),
  })
})

afterEach(() => vi.unstubAllGlobals())

describe('coding-agent model catalogs', () => {
  it('keeps named ACP instances in memory and withdraws stale model choices', async () => {
    const { modelCatalogs } = await import('../src/models')
    const { catalog, load } = modelCatalogs.acp
    const models = [{ model: 'private-id/alpha', displayName: 'Private · Alpha' }]
    request.mockResolvedValueOnce({ connected: true, models, stale: false })
    await load()
    expect(catalog.models).toEqual(models)
    expect(localStorage.getItem('fixture-installation:cairn-models:acp')).toBeNull()
    request.mockResolvedValueOnce({ connected: true, models: [], stale: true })
    await load()
    expect(catalog.models).toEqual([])
    request.mockResolvedValueOnce({ connected: true, models, stale: false })
    await load()
    request.mockRejectedValueOnce(new Error('Unavailable'))
    await load()
    expect(catalog.models).toEqual([])
  })

  it('reports a missing availability route as a failed check', async () => {
    const { modelCatalogs } = await import('../src/models')
    const models = modelCatalogs.opencode
    request.mockRejectedValueOnce(new FixtureApiError('Not found', 404))
    await models.checkConnection()
    expect(request.mock.calls[0][0]).toBe('/opencode/model-availability')
    expect(models.connection).toMatchObject({ loaded: true, failed: true })
    expect(models.catalog.connected).toBeUndefined()

    request.mockRejectedValueOnce(new FixtureApiError('Installation not found.', 404))
    await models.checkConnection()
    expect(models.connection.failed).toBe(true)
  })

  it('distinguishes fresh partial results from cached rows after a transport failure', async () => {
    const { modelCatalogs } = await import('../src/models')
    const models = modelCatalogs.antigravity
    const inventory = {
      connected: true,
      models: [{ model: 'gemini' }],
      stale: false,
      error: 'One account needs a connection',
    }
    request.mockResolvedValueOnce(inventory)
    await models.load()
    expect(models.catalog).toMatchObject({ ...inventory, inventoryReceived: true })
    request.mockResolvedValueOnce({ ...inventory, stale: true })
    await models.load()
    expect(models.catalog.inventoryReceived).toBe(true)
    request.mockResolvedValueOnce({ ...inventory, stale: true, models: [] })
    await models.load()
    expect(models.catalog).toMatchObject({ models: inventory.models, inventoryReceived: false })
    request.mockRejectedValueOnce(new Error('Offline'))
    await models.load()
    expect(models.catalog).toMatchObject({ models: inventory.models, stale: true, error: 'Offline' })
  })

  it('uses a successful inventory status after an availability request fails', async () => {
    const { modelCatalogs } = await import('../src/models')
    const models = modelCatalogs.opencode
    request.mockResolvedValueOnce({ connected: true })
    await models.checkConnection()
    request.mockRejectedValueOnce(new FixtureApiError('Temporarily unavailable', 503))
    await models.checkConnection()

    request.mockResolvedValueOnce({
      connected: false,
      models: [],
      stale: false,
      error: '',
    })
    await models.load()
    expect(models.connection.failed).toBe(true)
    expect(models.catalog.connected).toBe(false)
  })

  it('keeps a newer confirmed connection result when an older inventory arrives', async () => {
    const { modelCatalogs } = await import('../src/models')
    const models = modelCatalogs.opencode
    const older = Promise.withResolvers<unknown>()
    request.mockReturnValueOnce(older.promise)
    const inventory = models.load()
    request.mockResolvedValueOnce({ connected: false })
    await models.checkConnection()

    const recheck = Promise.withResolvers<{ connected: boolean }>()
    request.mockReturnValueOnce(recheck.promise)
    older.resolve({
      connected: true,
      models: [],
      stale: false,
      error: '',
    })
    await inventory
    expect(models.catalog.connected).toBe(false)
    expect(models.connection.loading).toBe(true)

    recheck.resolve({ connected: false })
    await models.checkConnection()
    expect(models.catalog.connected).toBe(false)
  })

  it('refreshes saved preferences after an already pending catalog request finishes', async () => {
    let resolvePrevious!: (value: unknown) => void
    request.mockReturnValueOnce(new Promise(resolve => resolvePrevious = resolve))
    const defaults = { model: 'opencode/inherited-model', reasoning: '', speed: '' }
    const response = {
      models: [],
      checkedAt: 1,
      stale: false,
      error: '',
    }
    request.mockResolvedValueOnce({ ...response, checkedAt: 2, nativeDefaults: defaults })
    const { modelCatalogs } = await import('../src/models')
    const previous = modelCatalogs.opencode.load()
    const refreshed = modelCatalogs.opencode.refresh()
    expect(modelCatalogs.opencode.catalog.loaded).toBe(false)
    expect(request).toHaveBeenCalledTimes(1)
    resolvePrevious(response)
    await previous
    await refreshed
    expect(request).toHaveBeenCalledTimes(2)
    expect(modelCatalogs.opencode.catalog.nativeDefaults).toEqual(defaults)
  })

  it('clears inherited preferences when a refresh omits the reset installation defaults', async () => {
    const defaults = { model: 'opencode/inherited-model', reasoning: '', speed: '' }
    const response = {
      models: [{ model: 'opencode/inherited-model' }],
      checkedAt: 1,
      stale: false,
      error: '',
    }
    request.mockResolvedValueOnce({ ...response, nativeDefaults: defaults })
    const { modelCatalogs } = await import('../src/models')
    await modelCatalogs.opencode.load()
    expect(modelCatalogs.opencode.catalog.nativeDefaults).toEqual(defaults)
    request.mockResolvedValueOnce({ ...response, checkedAt: 2 })
    await modelCatalogs.opencode.load()
    expect(modelCatalogs.opencode.catalog.nativeDefaults).toBeUndefined()
  })

  it('scopes saved labels and late availability results when Beacon selects the installation after import', async () => {
    const { state } = await import('../src/api')
    state.installationId = ''
    const { modelCatalogs } = await import('../src/models')
    localStorage.setItem('first:cairn-models:codex', JSON.stringify({ models: [{ model: 'first-model' }], connected: true }))
    state.installationId = 'first'
    expect(modelCatalogs.codex.catalog.models[0].model).toBe('first-model')

    const availability = Promise.withResolvers<{ connected: boolean }>()
    request.mockReturnValueOnce(availability.promise)
    const pending = modelCatalogs.codex.checkConnection()
    state.installationId = 'second'
    expect(modelCatalogs.codex.catalog.models).toEqual([])
    availability.resolve({ connected: false })
    await pending

    expect(modelCatalogs.codex.catalog.connected).toBeUndefined()
    expect(localStorage.getItem('second:cairn-models:codex')).toBeNull()
    expect(localStorage.getItem('cairn-models:codex')).toBeNull()
    state.installationId = 'first'
    expect(modelCatalogs.codex.catalog.connected).toBe(false)
  })

  it('keeps whether an agent is connected across reloads', async () => {
    const response = {
      models: [],
      checkedAt: null,
      stale: false,
      error: 'Connect an OpenCode model-provider API key in Connections to choose a model.',
    }
    request.mockResolvedValueOnce({ ...response, connected: false })
    let { modelCatalogs } = await import('../src/models')
    expect(modelCatalogs.opencode.catalog.connected).toBeUndefined()
    await modelCatalogs.opencode.load()
    expect(modelCatalogs.opencode.catalog.connected).toBe(false)

    vi.resetModules()
    ;({ modelCatalogs } = await import('../src/models'))
    expect(modelCatalogs.opencode.catalog.connected).toBe(false)
  })

  it('loads the Antigravity catalog with its reasoning levels from its own endpoint', async () => {
    const gemini = {
      model: 'gemini-4-neon',
      displayName: 'Gemini 4 Neon',
      description: 'Via Gemini API, Google Cloud',
      isDefault: true,
      defaultReasoningEffort: 'high',
      supportedReasoningEfforts: [{ reasoningEffort: 'low', description: '' }, { reasoningEffort: 'high', description: '' }],
    }
    request.mockResolvedValueOnce({
      models: [gemini],
      checkedAt: 1,
      stale: false,
      error: '',
    })
    const { modelCatalogs } = await import('../src/models')
    await modelCatalogs.antigravity.load()
    expect(request).toHaveBeenCalledWith('/antigravity/models', { method: 'GET' })
    expect(modelCatalogs.antigravity.catalog.models).toEqual([gemini])
    expect(localStorage.getItem('fixture-installation:cairn-models:antigravity')).toContain('gemini-4-neon')
  })

  it('deduplicates requests per engine while refreshing different engines independently', async () => {
    let resolveCodex!: (value: unknown) => void
    const codex = new Promise(resolve => resolveCodex = resolve)
    request.mockImplementation((path: string) => path === '/codex/models'
      ? codex
      : Promise.resolve({
          models: [{ model: 'fixture-claude' }],
          checkedAt: 2,
          stale: false,
          error: '',
        }))
    const { modelCatalogs } = await import('../src/models')
    const first = modelCatalogs.codex.load()
    expect(modelCatalogs.codex.load()).toBe(first)
    await modelCatalogs.claude.load()
    expect(modelCatalogs.codex.catalog.loading).toBe(true)
    expect(modelCatalogs.claude.catalog.models[0].model).toBe('fixture-claude')
    resolveCodex({
      models: [{ model: 'fixture-codex' }],
      checkedAt: 1,
      stale: false,
      error: '',
    })
    await first
    expect(request.mock.calls.map(([path]) => path)).toEqual(['/codex/models', '/claude/models'])
    expect(modelCatalogs.codex.catalog.models[0].model).toBe('fixture-codex')
    expect(modelCatalogs.codex.catalog.loading).toBe(false)
    expect(localStorage.getItem('fixture-installation:cairn-models:codex')).toContain('fixture-codex')
    expect(localStorage.getItem('fixture-installation:cairn-models:claude')).toContain('fixture-claude')
  })

  it('preserves saved model labels after a failed refresh and allows retry', async () => {
    localStorage.setItem('fixture-installation:cairn-models:claude', JSON.stringify({ models: [{ model: 'saved-claude' }], connected: true }))
    request.mockRejectedValueOnce(new Error('Fixture unavailable'))
    const { modelCatalogs } = await import('../src/models')
    await modelCatalogs.claude.load()
    expect(modelCatalogs.claude.catalog.models[0].model).toBe('saved-claude')
    expect(modelCatalogs.claude.catalog.error).toBe('Fixture unavailable')
    expect(modelCatalogs.codex.catalog.models).toEqual([])
    request.mockResolvedValueOnce({
      models: [{ model: 'new-claude' }],
      connected: true,
      checkedAt: 3,
      stale: false,
      error: '',
    })
    await modelCatalogs.claude.load()
    expect(modelCatalogs.claude.catalog.models[0].model).toBe('new-claude')
    expect(modelCatalogs.claude.catalog.error).toBe('')
  })

  it('keeps and persists inventory when a connection is confirmed but model discovery is stale', async () => {
    const saved = [{ model: 'opencode/saved-model' }]
    localStorage.setItem('fixture-installation:cairn-models:opencode', JSON.stringify({ models: saved, connected: true }))
    const { modelCatalogs } = await import('../src/models')
    const catalog = modelCatalogs.opencode.catalog
    request.mockResolvedValueOnce({
      connected: true,
      models: [],
      stale: true,
      error: 'Inventory unavailable',
    })
    await modelCatalogs.opencode.load()
    expect(catalog).toMatchObject({
      connected: true,
      models: saved,
      stale: true,
      error: 'Inventory unavailable',
    })
    expect(localStorage.getItem('fixture-installation:cairn-models:opencode')).toContain('opencode/saved-model')

    request.mockResolvedValueOnce({
      connected: true,
      models: [],
      stale: false,
      error: '',
    })
    await modelCatalogs.opencode.load()
    expect(catalog.models).toEqual([])
  })
})
