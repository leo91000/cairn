import type { Ref } from 'vue'
import { onBeforeUnmount, onMounted, ref } from 'vue'
import { focusAndReveal } from './navigation-focus'
import { typingTarget } from './shortcuts'

/** The search field above a list of links: `/` reaches it, the arrows walk the names, Escape clears it. */
export function useListSearch(query: Ref<string>) {
  const search = ref<HTMLInputElement>()
  const list = ref<HTMLElement>()

  function searchKey(event: KeyboardEvent) {
    if (event.key !== '/' || event.defaultPrevented || event.metaKey || event.ctrlKey || event.altKey
      || typingTarget(event.target) || document.querySelector('dialog:modal, [popover]:popover-open')) {
      return
    }

    if (focusAndReveal(search.value))
      event.preventDefault()
  }

  function move(event: KeyboardEvent, step: number) {
    // The same keys choose a word being composed.
    if (event.isComposing)
      return

    const links = [...list.value?.querySelectorAll<HTMLElement>('a') ?? []]
    const at = links.indexOf(document.activeElement as HTMLElement)
    // From anything but the field or a name, such as a filter above the list, the arrows keep scrolling.
    if (at < 0 && (step < 0 || document.activeElement !== search.value))
      return
    event.preventDefault()
    focusAndReveal(at + step < 0 ? search.value : links[Math.min(at + step, links.length - 1)])
  }

  function clear(event: KeyboardEvent) {
    if (!query.value || event.isComposing)
      return
    event.stopPropagation()
    query.value = ''
  }

  onMounted(() => document.addEventListener('keydown', searchKey))
  onBeforeUnmount(() => document.removeEventListener('keydown', searchKey))

  return {
    search,
    list,
    move,
    clear,
  }
}
