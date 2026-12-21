/**
 * Only claim a horizontal, single-finger gesture. Keep text selection,
 * native scrolling and the composer independent of the two drawers.
 */
export function drawerSwipe(onSwipe: (direction: 'left' | 'right') => void, edgeOnly = false) {
  let start: {
    x: number
    y: number
    id: number
    inward?: 'left' | 'right'
  } | undefined

  function cancel() {
    start = undefined
  }

  return {
    touchstart(event: TouchEvent) {
      cancel()
      if (event.touches.length !== 1 || !(event.target instanceof Element))
        return
      if (event.target.closest('input,textarea,select,[contenteditable=true],.chat-composer,video,iframe,[data-testid=queued-message]'))
        return

      const { clientX: x, clientY: y, identifier: id } = event.touches[0]!
      const inward = x <= 32 ? 'right' : x >= innerWidth - 32 ? 'left' : undefined
      if (edgeOnly && !inward)
        return
      start = {
        x,
        y,
        id,
        inward,
      }
    },
    touchmove(event: TouchEvent) {
      const touch = event.touches[0]
      if (!start || !touch || event.touches.length !== 1 || touch.identifier !== start.id)
        return cancel()
      const dx = touch.clientX - start.x
      const dy = touch.clientY - start.y
      if (Math.abs(dy) > 10 && Math.abs(dy) >= Math.abs(dx))
        cancel()
    },
    touchcancel: cancel,
    touchend(event: TouchEvent) {
      const origin = start
      cancel()
      const touch = event.changedTouches[0]
      if (!origin || !touch || touch.identifier !== origin.id || event.touches.length || event.defaultPrevented || !window.getSelection()?.isCollapsed)
        return
      const dx = touch.clientX - origin.x
      const direction = dx > 0 ? 'right' : 'left'
      if (origin.inward && edgeOnly && direction !== origin.inward)
        return
      if (Math.abs(dx) >= 58 && Math.abs(dx) > Math.abs(touch.clientY - origin.y) * 1.3)
        onSwipe(direction)
    },
  }
}
