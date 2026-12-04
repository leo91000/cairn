let incomingDraft: { path: string, text: string } | undefined

export function captureLegacyDraft() {
  const url = new URL(window.location.href)
  const text = url.searchParams.get('draft')
  if (text === null)
    return

  url.searchParams.delete('draft')
  window.history.replaceState(window.history.state, '', url.href)
  if (text && /(?:^|\/)chats(?:\/[^/]+)?\/?$/.test(url.pathname))
    incomingDraft = { path: url.pathname, text }
}

export function takeLegacyDraft(path: string) {
  const draft = incomingDraft
  incomingDraft = undefined
  return draft?.path === path ? draft.text : undefined
}
