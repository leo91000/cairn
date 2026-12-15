import type { Ref } from 'vue'
import {
  computed,
  onBeforeUnmount,
  onMounted,
  watch,
} from 'vue'
import { useRoute } from 'vue-router'
import { modifier } from './shortcuts'

/** Forward input from the detached action bar to the editor scrollport. */
export function useConfigurationScroll(mainScroller: Ref<HTMLElement | undefined>) {
  const route = useRoute()
  const configurationActions = computed(() => route.meta.configurationActions === true)
  const webkit = navigator.vendor === 'Apple Computer, Inc.'
  let configurationScrollAnchor: string | undefined
  const touchScrollThreshold = 8
  let actionTouch: {
    id: number
    x: number
    y: number
    time: number
    velocity: number
    scrolling: boolean
  } | undefined
  let actionFlickFrame = 0
  let stoppingTouch: number | undefined

  // Keep scrolling available from the reserved action row as well as the editor.
  function scrollFromConfigurationWheel(event: WheelEvent) {
    const scroller = mainScroller.value
    if (!scroller || event.ctrlKey || (!event.deltaX && !event.deltaY))
      return

    const shiftToHorizontal = event.shiftKey && !event.deltaX && !webkit
    const horizontal = shiftToHorizontal ? event.deltaY : event.deltaX
    const vertical = shiftToHorizontal ? 0 : event.deltaY
    const page = event.deltaMode === WheelEvent.DOM_DELTA_PAGE
    const distance = event.deltaMode === WheelEvent.DOM_DELTA_LINE ? 40 : 1
    event.preventDefault()
    scroller.scrollBy(
      horizontal * (page ? scroller.clientWidth : distance),
      vertical * (page ? scroller.clientHeight : distance),
    )
  }

  function scrollFromConfigurationKey(event: KeyboardEvent) {
    const scroller = mainScroller.value
    if (!scroller || event.defaultPrevented || event.isComposing)
      return

    const {
      key,
      altKey,
      ctrlKey,
      metaKey,
      shiftKey,
    } = event
    const arrow = key === 'ArrowUp' || key === 'ArrowDown'
    const space = key === ' ' && !(event.target instanceof HTMLButtonElement)
    const page = key === 'PageUp' || key === 'PageDown' || space
    const boundary = key === 'Home' || key === 'End'
    if (!arrow && !page && !boundary)
      return

    const chromium = navigator.vendor === 'Google Inc.'
    const firefox = navigator.vendor === ''
    const firefoxOnMac = firefox && modifier === '⌘'
    const backwards = key === 'ArrowUp' || key === 'PageUp' || key === 'Home' || (space && shiftKey)
    const shiftPage = shiftKey && !altKey && !ctrlKey && !metaKey && (space || (firefox && page))
    const edge = backwards ? scroller.scrollTop : scroller.scrollHeight
    const viewport = scroller.clientHeight * 0.9
    const line = webkit ? 75 : 40
    let distance = arrow ? line : page ? viewport : edge

    if (altKey || ctrlKey || metaKey || shiftKey) {
      // Keep the focused button's scroll shortcuts when it is outside the scrollport.
      if (webkit && arrow) {
        if (modifier === '⌘' && metaKey)
          distance = edge
        else if (modifier === '⌘' && altKey)
          distance = viewport
      }
      else if ((chromium || firefoxOnMac) && arrow && altKey && !ctrlKey && !metaKey && !shiftKey) {
        distance = viewport
      }
      else if (firefoxOnMac && arrow && metaKey && !altKey && !ctrlKey && !shiftKey) {
        distance = edge
      }
      else if (ctrlKey && !altKey && !metaKey && !shiftKey && ((firefox && !firefoxOnMac && (arrow || boundary)) || (chromium && boundary))) {
        distance = edge
      }
      else if (!shiftPage) {
        return
      }
    }

    event.preventDefault()
    scroller.scrollBy(0, backwards ? -distance : distance)
  }

  function recordConfigurationScrollAnchor(event: FocusEvent | PointerEvent) {
    const target = event.target
    if (!(target instanceof Element) || (event.type === 'focusin' && target === document.body))
      return

    // Keep the browser's Tab starting point in the detached row when focus falls to body.
    configurationScrollAnchor = configurationActions.value && target.closest('#coding-configuration-actions')
      ? route.fullPath
      : undefined
  }

  function beginConfigurationSwipe(event: TouchEvent) {
    const touch = event.touches.length === 1 ? event.touches[0] : undefined
    actionTouch = touch
      ? {
          id: touch.identifier,
          x: touch.clientX,
          y: touch.clientY,
          time: event.timeStamp,
          velocity: 0,
          scrolling: false,
        }
      : undefined
  }

  function moveConfigurationSwipe(event: TouchEvent) {
    const scroller = mainScroller.value
    const touch = event.touches.length === 1 ? event.touches[0] : undefined
    if (!scroller || !actionTouch || !touch || touch.identifier !== actionTouch.id || !event.cancelable)
      return

    const deltaY = actionTouch.y - touch.clientY
    const horizontal = Math.abs(actionTouch.x - touch.clientX)
    const vertical = Math.abs(deltaY)
    if (!actionTouch.scrolling && Math.max(horizontal, vertical) < touchScrollThreshold)
      return

    // Keep the gesture on the detached row while a curved swipe resolves into vertical scrolling.
    event.preventDefault()
    if (!actionTouch.scrolling && horizontal > vertical)
      return

    actionTouch.scrolling = true
    scroller.scrollBy(0, deltaY)
    actionTouch.velocity = deltaY / Math.max(1, event.timeStamp - actionTouch.time)
    actionTouch.y = touch.clientY
    actionTouch.time = event.timeStamp
  }

  function endConfigurationSwipe(event: TouchEvent) {
    const action = actionTouch
    actionTouch = undefined
    const scroller = mainScroller.value
    if (!scroller || !action?.scrolling || event.type === 'touchcancel' || event.timeStamp - action.time > 100)
      return

    // A fast release continues the flick. A finger that paused leaves the editor in place.
    const distance = Math.min(scroller.clientHeight, Math.abs(action.velocity) * 120)
    if (distance >= 24)
      continueConfigurationFlick(scroller, Math.sign(action.velocity) * distance)
  }

  function continueConfigurationFlick(scroller: HTMLElement, distance: number) {
    const start = scroller.scrollTop
    const end = Math.max(0, Math.min(scroller.scrollHeight - scroller.clientHeight, start + distance))
    if (start === end)
      return

    const startedAt = performance.now()
    const duration = Math.min(280, Math.max(150, Math.abs(end - start) * 2))
    const configurationRoute = route.fullPath
    let previousTop = start

    function advance(now: number) {
      actionFlickFrame = 0
      if (mainScroller.value !== scroller || route.fullPath !== configurationRoute || scroller.scrollTop !== previousTop)
        return

      const progress = Math.max(0, Math.min(1, (now - startedAt) / duration))
      const eased = 1 - (1 - progress) ** 3
      scroller.scrollTop = start + (end - start) * eased
      previousTop = scroller.scrollTop
      if (progress < 1)
        actionFlickFrame = requestAnimationFrame(advance)
    }

    actionFlickFrame = requestAnimationFrame(advance)
  }

  function stopConfigurationFlick() {
    if (!actionFlickFrame)
      return false

    cancelAnimationFrame(actionFlickFrame)
    actionFlickFrame = 0
    return true
  }

  function touchConfigurationScrollport(event: TouchEvent) {
    const wasFlicking = stopConfigurationFlick()
    stoppingTouch = wasFlicking && event.touches.length === 1 ? event.touches[0]?.identifier : undefined
  }

  function handOffConfigurationTouch(event: PointerEvent) {
    // The browser has taken over a native pan or otherwise cancelled this pointer.
    if (event.pointerType === 'touch' && event.isPrimary)
      stoppingTouch = undefined
  }

  function finishConfigurationScrollportTouch(event: TouchEvent) {
    const identifier = stoppingTouch
    stoppingTouch = undefined
    if (identifier === undefined || event.type === 'touchcancel' || !event.cancelable)
      return

    // Suppress a stopping tap on release, including drift the browser still considers a tap.
    if (Array.from(event.changedTouches).some(touch => touch.identifier === identifier))
      event.preventDefault()
  }

  function scrollFromBody(event: KeyboardEvent) {
    if (event.target === document.body && configurationScrollAnchor === route.fullPath)
      scrollFromConfigurationKey(event)
  }

  watch(() => route.fullPath, () => {
    configurationScrollAnchor = undefined
  })
  onMounted(() => {
    document.addEventListener('focusin', recordConfigurationScrollAnchor)
    document.addEventListener('pointerdown', recordConfigurationScrollAnchor, true)
  })
  onBeforeUnmount(() => {
    stopConfigurationFlick()
    document.removeEventListener('focusin', recordConfigurationScrollAnchor)
    document.removeEventListener('pointerdown', recordConfigurationScrollAnchor, true)
  })

  return {
    configurationActions,
    scrollFromBody,
    scrollFromConfigurationKey,
    scrollFromConfigurationWheel,
    touchConfigurationScrollport,
    handOffConfigurationTouch,
    finishConfigurationScrollportTouch,
    beginConfigurationSwipe,
    moveConfigurationSwipe,
    endConfigurationSwipe,
  }
}
