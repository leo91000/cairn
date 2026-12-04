const returnKey = 'cairn-installation-return'
const returnLifetime = 5 * 60 * 1000

export function saveBeaconOAuthReturn(destination?: string) {
  try {
    localStorage.removeItem(returnKey)
  }
  catch {}

  try {
    sessionStorage.removeItem(returnKey)
    if (destination)
      sessionStorage.setItem(returnKey, destination)
  }
  catch (error) {
    if (destination && error instanceof DOMException && error.name === 'QuotaExceededError') {
      try {
        localStorage.setItem(returnKey, JSON.stringify({ destination, expiresAt: Date.now() + returnLifetime }))
      }
      catch {}
    }
  }
}

export function takeBeaconOAuthReturn() {
  try {
    const destination = sessionStorage.getItem(returnKey)
    sessionStorage.removeItem(returnKey)
    if (destination)
      return destination
  }
  catch {}

  try {
    const fallback = localStorage.getItem(returnKey)
    localStorage.removeItem(returnKey)
    const saved = JSON.parse(fallback || 'null')
    if (typeof saved?.destination === 'string' && typeof saved.expiresAt === 'number' && saved.expiresAt > Date.now())
      return saved.destination
  }
  catch {}
}
