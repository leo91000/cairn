// Set by Beacon when HTML deliverables can run on their own registrable domain.
const root = typeof document !== 'undefined' ? document.getElementById('app') : null
export const usercontentOrigin = root?.getAttribute?.('data-usercontent-origin') || ''

/**
 * Sends `html` once to the user content loader in `frame`.
 * The loader runs sandboxed without `allow-same-origin`, so its messages come from
 * the opaque origin `null`; anything else is not the frame Cairn created.
 */
export function feedDeliverableFrame(frame: HTMLIFrameElement, html: string, host: Window = window) {
  const listener = (event: MessageEvent) => {
    const target = frame.contentWindow
    if (!target || event.source !== target || event.origin !== 'null' || event.data?.type !== 'cairn:deliverable-ready')
      return
    host.removeEventListener('message', listener)
    target.postMessage({ type: 'cairn:deliverable-render', html }, '*')
  }

  host.addEventListener('message', listener)
  return () => host.removeEventListener('message', listener)
}
