let incomingDraft: { path: string, text: string } | undefined
const handoffKey = 'cairn-legacy-draft-handoff'
const fragmentKey = 'cairn_legacy_draft'

export function captureLegacyDraft() {
  const url = new URL(window.location.href)
  const fragment = new URLSearchParams(url.hash.slice(1))
  const transferred = url.hash.startsWith(`#${fragmentKey}=`)
  const text = url.searchParams.get('draft') ?? (transferred ? fragment.get(fragmentKey) : null)
  let saved: { path: string, text: string, expiresAt: number } | undefined
  try {
    const raw = sessionStorage.getItem(handoffKey)
    if (raw !== null) {
      sessionStorage.removeItem(handoffKey)
      saved = JSON.parse(raw)
    }
  }
  catch {}

  if (text !== null || transferred) {
    url.searchParams.delete('draft')
    if (transferred)
      url.hash = fragment.get('hash') || ''
    window.history.replaceState(window.history.state, '', url.href)
  }

  const handoff = saved?.path === url.pathname && saved.expiresAt > Date.now() ? saved.text : undefined
  const draft = text ?? handoff
  incomingDraft = draft && /(?:^|\/)chats(?:\/[^/]+)?\/?$/.test(url.pathname) ? { path: url.pathname, text: draft } : undefined
}

export function forwardLegacyDraft(target: URL) {
  const current = new URL(window.location.href)
  if (incomingDraft?.path !== current.pathname || !/(?:^|\/)chats(?:\/[^/]+)?\/?$/.test(target.pathname))
    return

  if (target.origin === current.origin) {
    try {
      sessionStorage.setItem(handoffKey, JSON.stringify({ ...incomingDraft, path: target.pathname, expiresAt: Date.now() + 60000 }))
      return
    }
    catch {}
  }

  // A fragment stays in the browser across origins. Keep any original anchor
  // so the destination can restore it while stripping the handoff.
  target.hash = new URLSearchParams({ [fragmentKey]: incomingDraft.text, hash: target.hash }).toString()
}

export function takeLegacyDraft(path: string) {
  const draft = incomingDraft
  incomingDraft = undefined
  return draft?.path === path ? draft.text : undefined
}
