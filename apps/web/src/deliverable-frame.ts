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
 * so a page that reloads itself (`location.reload()`) renders again.
 * The loader runs sandboxed without `allow-same-origin`, so its messages come from
 * the opaque origin `null`. It must also echo the random `frame` parameter of
 * `frame.src`: a site the deliverable navigated its frame to runs there too, but
 * cannot know it.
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
    const token = new URL(frame.src).searchParams.get('frame')
    if (!token || event.data.frame !== token)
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

/** A fresh, unguessable frame name for the user content loader's `frame` query parameter. */
export function deliverableFrameUrl(origin: string) {
  return `${origin}/?frame=${crypto.randomUUID()}`
}
