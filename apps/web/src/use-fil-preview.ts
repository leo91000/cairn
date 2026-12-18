import type { ComputedRef, WatchSource } from 'vue'
import type { FilItem } from './signal'
import {
  onBeforeUnmount,
  onMounted,
  ref,
  watch,
} from 'vue'
import {
  filPreviewContainsPoint,
  filPreviewCoversFocus,
  filPreviewFocusBounds,
  filPreviewOwnsFocus,
  filPreviewPlacement,
  keepFilPreviewOnScroll,
} from './fil-view'

export function useFilPreview(sections: WatchSource<unknown>, flat: ComputedRef<FilItem[]>, active: () => boolean, activeScroller: () => HTMLElement | null) {
  // Previewing a result leaves its read mark untouched.
  const peeked = ref<{ item: FilItem, placement: NonNullable<ReturnType<typeof filPreviewPlacement>> } | null>(null)
  const peekCard = ref<HTMLElement>()
  let peekTarget: HTMLElement | undefined
  let peekTimer: ReturnType<typeof setTimeout> | undefined
  let hidePeekTimer: ReturnType<typeof setTimeout> | undefined
  let peekPointer: { x: number, y: number } | undefined
  const hoverable = typeof matchMedia === 'function' && matchMedia('(hover: hover)').matches

  function positionPreview(item: FilItem) {
    const target = peekTarget
    const row = target?.closest('[data-fil-key]')
    const focusedBounds = target && filPreviewFocusBounds(target, innerWidth, innerHeight)
    const placement = row && filPreviewPlacement(row.getBoundingClientRect(), innerWidth, innerHeight, focusedBounds)
    if (placement)
      peeked.value = { item, placement }
    else
      unpeek()
  }

  function peek(item: FilItem, event: MouseEvent | FocusEvent) {
    const target = event.currentTarget as HTMLElement
    // Keyboard focus owns its preview until it moves or Escape dismisses it.
    if (event instanceof MouseEvent && peekTarget !== target
      && (peekTarget?.matches(':focus') || filPreviewContainsPoint(peekCard.value?.getBoundingClientRect(), event.clientX, event.clientY))) {
      return
    }

    if (event instanceof MouseEvent)
      peekPointer = { x: event.clientX, y: event.clientY }
    if (event.type === 'focus' && peekTarget && !filPreviewOwnsFocus(peekTarget, target))
      unpeek()
    if (!item.preview || !hoverable) {
      if (!peekTarget?.matches(':hover, :focus'))
        unpeek()
      return
    }

    clearTimeout(peekTimer)
    keepPeek()
    if (peekTarget !== target)
      peeked.value = null
    peekTarget = target
    window.addEventListener('scroll', onExternalScroll, { capture: true, passive: true })
    peekTimer = setTimeout(() => {
      peekTimer = undefined
      positionPreview(item)
    }, 350)
  }

  function unpeek() {
    window.removeEventListener('scroll', onExternalScroll, true)
    clearTimeout(peekTimer)
    clearTimeout(hidePeekTimer)
    peekTimer = undefined
    hidePeekTimer = undefined
    peekTarget = undefined
    peekPointer = undefined
    peeked.value = null
  }

  function onExternalScroll(event: Event) {
    // The Fil handles its own scroll ownership. A pending card measures focus when it opens.
    if (!active() || event.target === activeScroller() || !peekTarget || !peeked.value || !peekCard.value)
      return

    if (filPreviewCoversFocus(peekCard.value.getBoundingClientRect(), peekTarget, innerWidth, innerHeight))
      positionPreview(peeked.value.item)
  }

  function keepPeek() {
    clearTimeout(hidePeekTimer)
    hidePeekTimer = undefined
  }

  function leavePeek() {
    // Preserve focus/hover ownership and allow the pointer to cross the gap to the card.
    if (peekTarget?.matches(':hover, :focus') || hidePeekTimer !== undefined)
      return
    clearTimeout(peekTimer)
    peekTimer = undefined
    keepPeek()
    hidePeekTimer = setTimeout(unpeek, 150)
  }

  function movePeekPointer(event: MouseEvent) {
    if (!peekTarget)
      return
    peekPointer = { x: event.clientX, y: event.clientY }
    if (!peeked.value)
      return
    // Keep the text hoverable by position without taking pointer hits from the Fil.
    if (filPreviewContainsPoint(peekCard.value?.getBoundingClientRect(), event.clientX, event.clientY))
      keepPeek()
    else
      leavePeek()
  }

  function dismissPeekOnFocus(event: FocusEvent) {
    if (peekTarget && !filPreviewOwnsFocus(peekTarget, event.target))
      unpeek()
  }

  function scrollPreview(scroller: HTMLElement) {
    if (!peekTarget)
      return
    if (!keepFilPreviewOnScroll(peekTarget, scroller, peekPointer, peekCard.value?.getBoundingClientRect())) {
      unpeek()
      return
    }

    keepPeek()
    if (peeked.value)
      positionPreview(peeked.value.item)
  }

  const isPreviewing = () => peekTimer !== undefined || !!peeked.value
  // A live update can move the trigger without scrolling. Keep the card clear of its new bounds.
  watch(sections, () => {
    if (isPreviewing() && !peekTarget?.isConnected) {
      unpeek()
    }
    else if (peeked.value) {
      const item = flat.value.find(item => item.key === peeked.value?.item.key)
      if (item?.preview)
        positionPreview(item)
      else
        unpeek()
    }
  }, { flush: 'post' })

  onMounted(() => {
    document.addEventListener('focusin', dismissPeekOnFocus)
    document.addEventListener('mousemove', movePeekPointer)
    window.addEventListener('resize', unpeek)
  })
  onBeforeUnmount(() => {
    unpeek()
    document.removeEventListener('focusin', dismissPeekOnFocus)
    document.removeEventListener('mousemove', movePeekPointer)
    window.removeEventListener('resize', unpeek)
  })

  return {
    peeked,
    peekCard,
    peek,
    unpeek,
    leavePeek,
    scrollPreview,
    isPreviewing,
  }
}
