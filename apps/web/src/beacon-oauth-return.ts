import { validAccountDraftReturn } from './workspace-drafts'

export const beaconOAuthReturnParam = 'cairn_oauth_return'
const returnPrefix = 'cairn-installation-return:'
const returnLifetime = 5 * 60 * 1000

function pruneOAuthReturns(storage: Storage) {
  for (let index = storage.length - 1; index >= 0; index--) {
    const key = storage.key(index)
    if (!key?.startsWith(returnPrefix))
      continue

    let expiresAt: unknown
    try {
      expiresAt = JSON.parse(storage.getItem(key) || 'null')?.expiresAt
    }
    catch {}

    if (typeof expiresAt !== 'number' || expiresAt <= Date.now())
      storage.removeItem(key)
  }
}

export function pruneBeaconOAuthReturns() {
  for (const storage of ['sessionStorage', 'localStorage'] as const) {
    try {
      pruneOAuthReturns(globalThis[storage])
    }
    catch {}
  }
}

export function clearBeaconOAuthReturns() {
  for (const storageName of ['sessionStorage', 'localStorage'] as const) {
    try {
      const storage = globalThis[storageName]
      for (let index = storage.length - 1; index >= 0; index--) {
        const key = storage.key(index)
        if (key?.startsWith(returnPrefix))
          storage.removeItem(key)
      }
    }
    catch {}
  }
}

export function saveBeaconOAuthReturn(id: string, destination: string, { tabOnly = false } = {}) {
  const saved = JSON.stringify({ destination, expiresAt: Date.now() + returnLifetime })
  const sensitive = tabOnly || /^\/plugins\/oauth\/callback(?:\?|$)/.test(destination)
  const storages = sensitive ? (['sessionStorage'] as const) : (['sessionStorage', 'localStorage'] as const)
  for (const storage of storages) {
    try {
      pruneOAuthReturns(globalThis[storage])
      globalThis[storage].setItem(returnPrefix + id, saved)
      return true
    }
    catch {}
  }

  return false
}

export function takeBeaconOAuthReturn(id: string | null) {
  if (!validAccountDraftReturn(id))
    return

  for (const storage of ['sessionStorage', 'localStorage'] as const) {
    try {
      const key = returnPrefix + id
      const raw = globalThis[storage].getItem(key)
      if (raw === null)
        continue

      globalThis[storage].removeItem(key)
      const saved = JSON.parse(raw)
      if (typeof saved?.destination === 'string' && typeof saved.expiresAt === 'number' && saved.expiresAt > Date.now())
        return saved.destination
    }
    catch {}
  }
}
