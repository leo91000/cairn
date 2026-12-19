// Set by Beacon when HTML deliverables can run on their own registrable domain.
const root = typeof document !== 'undefined' ? document.getElementById('app') : null
export const usercontentOrigin = root?.getAttribute?.('data-usercontent-origin') || ''

export interface DeliverableFrameOptions {
  host?: Window
  /**
   * Called when the loader has not announced itself: `loadGraceMs` after the frame
   * finished loading something else (DNS, TLS or HTTP error, blocked frame), or
   * after `timeoutMs` at most.
   */
  onUnavailable?: () => void
  timeoutMs?: number
  loadGraceMs?: number
}

/**
 * Sends `html` to the user content loader in `frame` each time it announces itself,
 * so a page that reloads itself (`location.reload()`, a link to `/`) renders again.
 * Other paths on that host are 404. The frame only ever receives its own deliverable.
 * The loader runs sandboxed without `allow-same-origin`, so its messages come from
 * the opaque origin `null`; anything else is not the frame Cairn created.
 */
export function feedDeliverableFrame(frame: HTMLIFrameElement, html: string, options: DeliverableFrameOptions = {}) {
  const {
    host = window,
    onUnavailable,
    timeoutMs = 10000,
    loadGraceMs = 1500,
  } = options
  let announced = false
  let timer = onUnavailable ? setTimeout(onUnavailable, timeoutMs) : undefined
  const loaded = () => {
    if (announced || !onUnavailable)
      return
    clearTimeout(timer)
    timer = setTimeout(onUnavailable, loadGraceMs)
  }

  const listener = (event: MessageEvent) => {
    const target = frame.contentWindow
    if (!target || event.source !== target || event.origin !== 'null' || event.data?.type !== 'cairn:deliverable-ready')
      return
    announced = true
    clearTimeout(timer)
    target.postMessage({ type: 'cairn:deliverable-render', html }, '*')
  }

  host.addEventListener('message', listener)
  frame.addEventListener('load', loaded)
  return () => {
    clearTimeout(timer)
    host.removeEventListener('message', listener)
    frame.removeEventListener('load', loaded)
  }
}
