import type { Ref } from 'vue'
import { watchEffect } from 'vue'

/**
 * Only claim a horizontal, single-finger gesture. Keep text selection,
 * native scrolling and the composer independent of the two drawers.
 */
export function drawerSwipe(onSwipe: (direction: 'left' | 'right') => void, canOpenFromEdge?: () => boolean) {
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
      let inward: 'left' | 'right' | undefined
      if (canOpenFromEdge) {
        if (!canOpenFromEdge() || !(event.currentTarget instanceof Element))
          return
        // Landscape can leave the Fil alongside the conversation.
        const { left, right } = event.currentTarget.getBoundingClientRect()
        inward = x <= left + 32 ? 'right' : x >= right - 32 ? 'left' : undefined
        if (!inward)
          return
      }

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
        return cancel()

      // Own an inward drag before a table or file rail can scroll underneath
      // the drawer. If the browser already started scrolling, leave it alone.
      if (start.inward && Math.abs(dx) > 8 && Math.abs(dx) > Math.abs(dy) * 1.3) {
        const direction = dx > 0 ? 'right' : 'left'
        if (direction !== start.inward || !event.cancelable || event.defaultPrevented || !window.getSelection()?.isCollapsed)
          return cancel()
        event.preventDefault()
      }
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
      if (origin.inward && (direction !== origin.inward || !canOpenFromEdge?.()))
        return
      if (Math.abs(dx) >= 58 && Math.abs(dx) > Math.abs(touch.clientY - origin.y) * 1.3)
        onSwipe(direction)
    },
  }
}

// A virtual keyboard can shrink and pan the visual viewport without resizing
// the layout viewport. Keep the dialog inside it, leaving pinch zoom to the browser.
export function useDrawerViewport(dialog: Ref<HTMLDialogElement | undefined>, enabled: () => boolean = () => true) {
  watchEffect((cleanup) => {
    const element = dialog.value
    const viewport = window.visualViewport
    if (!enabled() || !element || !viewport)
      return

    const resize = () => {
      const zoomed = viewport.scale !== 1
      element.classList.toggle('short-drawer', !zoomed && viewport.height <= 480)
      element.style.setProperty('--visible-top', zoomed ? '0px' : `${viewport.offsetTop}px`)
      element.style.setProperty('--visible-height', zoomed ? '100dvh' : `${viewport.height}px`)
    }

    resize()
    viewport.addEventListener('resize', resize)
    viewport.addEventListener('scroll', resize)
    cleanup(() => {
      viewport.removeEventListener('resize', resize)
      viewport.removeEventListener('scroll', resize)
    })
  })
}
