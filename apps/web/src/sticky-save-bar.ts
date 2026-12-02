import { ref, watchPostEffect } from 'vue'

const clearance = 8
const scrollInset = '--editor-save-clearance'

export function editorFocusScroll(top: number, bottom: number, visibleTop: number, visibleBottom: number) {
  if (bottom - top > visibleBottom - visibleTop || top < visibleTop)
    return top - visibleTop

  return Math.max(0, bottom - visibleBottom)
}

export function useStickySaveBar() {
  const saveBar = ref<HTMLElement>()

  watchPostEffect((onCleanup) => {
    const bar = saveBar.value
    const scroller = bar?.closest('main')
    if (!bar || !scroller)
      return

    const revealFocus = () => {
      const field = document.activeElement
      if (!(field instanceof HTMLElement) || field === scroller || !field.getClientRects().length || !scroller.contains(field) || bar.contains(field))
        return

      const pane = scroller.getBoundingClientRect()
      const footer = bar.getBoundingClientRect()
      const bounds = field.getBoundingClientRect()
      const bottom = Math.min(pane.bottom, footer.top) - clearance
      const top = pane.top + clearance
      if (bottom > top)
        scroller.scrollTop += editorFocusScroll(bounds.top, bounds.bottom, top, bottom)
    }

    let frame = 0

    function afterFocusScroll() {
      cancelAnimationFrame(frame)
      frame = requestAnimationFrame(revealFocus)
    }

    const observer = new ResizeObserver(() => {
      scroller.style.setProperty(scrollInset, `${bar.offsetHeight + clearance}px`)
      afterFocusScroll()
    })
    observer.observe(bar)
    observer.observe(scroller)
    scroller.addEventListener('focusin', afterFocusScroll)
    window.addEventListener('resize', afterFocusScroll)
    onCleanup(() => {
      observer.disconnect()
      cancelAnimationFrame(frame)
      scroller.removeEventListener('focusin', afterFocusScroll)
      window.removeEventListener('resize', afterFocusScroll)
      scroller.style.removeProperty(scrollInset)
    })
  })

  return saveBar
}
