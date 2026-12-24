import { ref, watchPostEffect } from 'vue'

const clearance = 8
const scrollInset = '--editor-save-clearance'
const topInset = '--editor-top-clearance'

export function editorFocusScroll(top: number, bottom: number, visibleTop: number, visibleBottom: number) {
  // A field that fills the space stays where the caret took it.
  if (top <= visibleTop && bottom >= visibleBottom)
    return 0

  if (bottom - top > visibleBottom - visibleTop || top < visibleTop)
    return top - visibleTop

  return Math.max(0, bottom - visibleBottom)
}

/** `covered` is the height of the controls that stay at the top of the page. */
export function useStickySaveBar(resizingContent?: () => HTMLElement | undefined, covered = 0) {
  const saveBar = ref<HTMLElement>()

  watchPostEffect((onCleanup) => {
    const bar = saveBar.value
    const scroller = bar?.closest<HTMLElement>('.page')
    if (!bar || !scroller)
      return

    const pressedPointers = new Set<number>()

    const revealFocus = () => {
      if (pressedPointers.size)
        return

      const field = document.activeElement
      if (!(field instanceof HTMLElement) || field === scroller || !field.getClientRects().length || !scroller.contains(field) || bar.contains(field))
        return

      const pane = scroller.getBoundingClientRect()
      const footer = bar.getBoundingClientRect()
      const bounds = field.getBoundingClientRect()
      const bottom = Math.min(pane.bottom, footer.top) - clearance
      const top = pane.top + covered + clearance
      if (bottom > top)
        scroller.scrollTop += editorFocusScroll(bounds.top, bounds.bottom, top, bottom)
    }

    let frame = 0

    function afterFocusScroll() {
      cancelAnimationFrame(frame)
      frame = requestAnimationFrame(revealFocus)
    }

    function holdPointer(event: PointerEvent) {
      pressedPointers.add(event.pointerId)
    }

    function releasePointer(event: PointerEvent) {
      pressedPointers.delete(event.pointerId)
    }

    function clearPointers() {
      pressedPointers.clear()
    }

    const observer = new ResizeObserver(() => {
      scroller.style.setProperty(scrollInset, `${bar.offsetHeight + clearance}px`)
      afterFocusScroll()
    })
    if (covered)
      scroller.style.setProperty(topInset, `${covered + clearance}px`)
    observer.observe(bar)
    observer.observe(scroller)

    const content = resizingContent?.()
    if (content)
      observer.observe(content)

    scroller.addEventListener('focusin', afterFocusScroll)
    scroller.addEventListener('pointerdown', holdPointer, true)
    window.addEventListener('pointerup', releasePointer, true)
    window.addEventListener('pointercancel', releasePointer, true)
    window.addEventListener('blur', clearPointers)
    window.addEventListener('resize', afterFocusScroll)
    onCleanup(() => {
      observer.disconnect()
      cancelAnimationFrame(frame)
      scroller.removeEventListener('focusin', afterFocusScroll)
      scroller.removeEventListener('pointerdown', holdPointer, true)
      window.removeEventListener('pointerup', releasePointer, true)
      window.removeEventListener('pointercancel', releasePointer, true)
      window.removeEventListener('blur', clearPointers)
      window.removeEventListener('resize', afterFocusScroll)
      scroller.style.removeProperty(scrollInset)
      if (covered)
        scroller.style.removeProperty(topInset)
    })
  })

  return saveBar
}
