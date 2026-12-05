export function trackMenuAnchor(
  trigger: HTMLElement,
  initial: DOMRect,
  move: (bounds: DOMRect) => void,
  exit: () => void,
) {
  let bounds = initial
  let frame: number | undefined
  let active = true
  const visibility = new IntersectionObserver(([entry]) => {
    if (active && entry && !entry.isIntersecting)
      anchorExited()
  })

  function stop() {
    if (!active)
      return
    active = false
    visibility.disconnect()
    if (frame !== undefined)
      cancelAnimationFrame(frame)
  }

  function anchorExited() {
    stop()
    exit()
  }

  function follow() {
    const next = trigger.getBoundingClientRect()
    if (!trigger.isConnected || !next.width || !next.height) {
      anchorExited()
      return
    }

    if (next.top !== bounds.top || next.bottom !== bounds.bottom || next.left !== bounds.left || next.right !== bounds.right) {
      bounds = next
      move(next)
    }

    if (active)
      frame = requestAnimationFrame(follow)
  }

  // A sibling can move the trigger without resizing it or scrolling its ancestors.
  visibility.observe(trigger)
  frame = requestAnimationFrame(follow)
  return stop
}
