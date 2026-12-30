import type { ComputedRef } from 'vue'
import type { Provider } from '../../../packages/contracts/accounts'
import type { ModelCatalog } from '../../../packages/contracts/models'
import { computed, reactive } from 'vue'
import { providers } from '../../../packages/contracts/accounts'
import { listModelAvailability } from '../../../packages/contracts/generated/listModelAvailability'
import { listModels } from '../../../packages/contracts/generated/listModels'
import { api, state } from './api'

// The last catalog is kept locally so pickers can label saved models without
// fetching on every page load; opening a picker refreshes it.
function stored(key: string | null): { models: ModelCatalog['models'], connected?: boolean } {
  if (!key)
    return { models: [] }
  try {
    const value = JSON.parse(localStorage.getItem(key) || 'null')
    if (Array.isArray(value?.models) && typeof value.connected === 'boolean')
      return { models: value.models, connected: value.connected }
  }
  catch {}

  return { models: [] }
}

function store(key: string | null, catalog: ReturnType<typeof stored>) {
  if (!key)
    return
  try {
    localStorage.setItem(key, JSON.stringify({ models: catalog.models, connected: catalog.connected }))
  }
  catch {}
}

function createCatalog(provider: Provider, installationId: string) {
  const scope = installationId ? `${installationId}:` : ''
  // ACP model labels include account names and IDs. Keep this inventory in memory only.
  const key = provider === 'acp' ? null : `${scope}cairn-models:${provider}`
  const saved = stored(key)
  const catalog = reactive({
    models: saved.models,
    // Unknown until the installation reports availability.
    connected: saved.connected as boolean | undefined,
    checkedAt: null as number | null,
    stale: false,
    error: '',
    loading: false,
    loaded: false,
    inventoryReceived: false,
    nativeDefaults: undefined as ModelCatalog['nativeDefaults'],
  })
  const connection = reactive({ loading: false, loaded: false, failed: false })
  let pendingConnection: Promise<void> | undefined
  let pending: Promise<void> | undefined
  let revision = 0
  let nextConnectionRequest = 0
  let appliedConnectionRequest = 0

  function applyConnection(value: ModelCatalog['connected'], request: number) {
    if (request < appliedConnectionRequest)
      return
    appliedConnectionRequest = request
    catalog.connected = value
  }

  function checkConnection() {
    if (pendingConnection)
      return pendingConnection
    const request = ++nextConnectionRequest
    const signal = AbortSignal.timeout(30000)
    connection.loading = true
    pendingConnection = listModelAvailability((path, options) => api(path, { ...options, signal }), { provider })
      .then((value) => {
        applyConnection(value.connected, request)
        connection.failed = false
        store(key, catalog)
      })
      .catch(() => {
        connection.failed = true
      })
      .finally(() => {
        connection.loading = false
        connection.loaded = true
        pendingConnection = undefined
      })
    return pendingConnection
  }

  function load() {
    if (pending)
      return pending
    const requestRevision = revision
    const connectionRequest = ++nextConnectionRequest
    catalog.loading = true
    catalog.inventoryReceived = false
    pending = listModels(api, { provider })
      .then((value) => {
        if (requestRevision !== revision)
          return
        // A stale, empty inventory can still confirm the account pool.
        const keepPrevious = provider !== 'acp' && value.connected === true && value.stale && !value.models.length
        const models = keepPrevious ? catalog.models : value.models
        applyConnection(value.connected, connectionRequest)
        // One account can be stale while another still returns usable rows.
        catalog.inventoryReceived = value.models.length > 0
        const connected = catalog.connected
        Object.assign(catalog, value, { models, nativeDefaults: value.nativeDefaults, connected })
        store(key, catalog)
        // Inventory can discover a rejected credential during its own provider call.
        if (value.connected !== connected)
          void (pendingConnection ?? Promise.resolve()).then(checkConnection)
      })
      .catch((error: Error) => {
        if (requestRevision === revision) {
          catalog.error = error.message
          catalog.stale = true
          if (provider === 'acp')
            catalog.models = []
        }
      })
      .finally(() => {
        if (requestRevision === revision) {
          catalog.loading = false
          catalog.loaded = true
        }

        pending = undefined
      })
    return pending
  }

  async function refresh() {
    // A request admitted before a configuration save may contain the old defaults.
    ++revision
    catalog.loaded = false
    await pending
    await load()
  }

  return {
    catalog,
    connection,
    checkConnection,
    load,
    refresh,
  }
}

// A direct chat route can import this module before Beacon selects the installation.
// Each catalog keeps its original storage key even if a request resolves after a switch.
export const modelCatalogs = reactive(Object.fromEntries(
  (Object.keys(providers) as Provider[]).map(provider => [provider, computed(() => createCatalog(provider, state.installationId))]),
) as Record<Provider, ComputedRef<ReturnType<typeof createCatalog>>>)
