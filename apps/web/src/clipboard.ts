/**
 * Copy text, with its HTML form for rich editors, or throw. A shared conversation has no origin of its own, so browsers refuse
 * it the clipboard API; a click can still copy as the keyboard does.
 */
export async function writeClipboard(text: string, html?: string) {
  if (globalThis.origin !== 'null') {
    if (html === undefined || typeof ClipboardItem === 'undefined' || !navigator.clipboard.write)
      return navigator.clipboard.writeText(text)
    return navigator.clipboard.write([new ClipboardItem({
      'text/plain': new Blob([text], { type: 'text/plain' }),
      'text/html': new Blob([html], { type: 'text/html' }),
    })])
  }

  let written = false
  // Safari enables the command without a selection only when this event is handled.
  const enable = (event: Event) => event.preventDefault()
  const write = (event: ClipboardEvent) => {
    event.clipboardData?.setData('text/plain', text)
    if (html !== undefined)
      event.clipboardData?.setData('text/html', html)
    event.preventDefault()
    event.stopImmediatePropagation()
    written = !!event.clipboardData
  }

  document.addEventListener('beforecopy', enable, true)
  document.addEventListener('copy', write, true)
  try {
    document.execCommand('copy')
  }
  finally {
    document.removeEventListener('beforecopy', enable, true)
    document.removeEventListener('copy', write, true)
  }

  if (!written)
    throw new Error('Clipboard unavailable')
}
