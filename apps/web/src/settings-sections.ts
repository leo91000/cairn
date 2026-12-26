import { nextTick, shallowRef, watch } from 'vue'
import { focusIsUnclaimed } from './navigation-focus'

/** A section asked for from the list of settings, again when it is the one already open. */
export const settingsSectionRequest = shallowRef<{ id: string, keyboard: boolean }>()

/** The installation could not say what it holds: its page shows neither what has access nor what changed. */
export const installationUnread = shallowRef(false)

/** What each page of the settings holds, in the order it shows it. */
export const settingsSections = {
  account: ['sign-in', 'notifications', 'appearance'],
  installation: ['people', 'tokens', 'changes'],
}

export function settingsSectionId(page: string, hash: string) {
  const id = hash.slice(1)
  return Object.entries(settingsSections).some(([name, ids]) => name === page && ids.includes(id)) ? id : undefined
}

const interactions = ['wheel', 'touchstart', 'pointerdown', 'keydown'] as const

/**
 * Brings a section to the top of its page, and the keyboard to its title when asked. What is above it may
 * still be loading: the section stays in place until the person scrolls, clicks or types.
 * `openPage` gives the keyboard to the page itself when the installation could not say what the section holds.
 */
export function revealSettingsSection(panel: HTMLElement, id: string, keyboard: boolean, openPage?: () => void) {
  let focusing = keyboard
  let stopped = false

  function align() {
    const section = panel.querySelector<HTMLElement>(`#${CSS.escape(id)}`)
    if (!section?.getClientRects().length) {
      if (focusing && installationUnread.value && focusIsUnclaimed(document)) {
        focusing = false
        openPage?.()
      }

      return
    }

    section.scrollIntoView({ block: 'start' })
    if (focusing) {
      focusing = false
      // A confirmation can stand in for the section.
      const titles = [...section.querySelectorAll<HTMLElement>('[data-confirmation-title], [data-section-title]')]
      titles.find(title => title.getClientRects().length)?.focus({ preventScroll: true })
    }
  }

  const observer = new ResizeObserver(align)
  // The list of settings answers first, once the page is updated: it keeps a focus it held.
  const stopWaiting = watch(installationUnread, async (unread) => {
    await nextTick()
    if (unread && !stopped)
      align()
  }, { flush: 'post' })

  function stop() {
    stopped = true
    stopWaiting()
    observer.disconnect()
    interactions.forEach(name => window.removeEventListener(name, stop, true))
  }

  // The key or click that asked for the section is still being handled.
  setTimeout(() => {
    if (!stopped)
      interactions.forEach(name => window.addEventListener(name, stop, { capture: true, passive: true }))
  })
  observer.observe(panel)
  align()

  return stop
}
