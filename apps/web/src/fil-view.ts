import type { FilSectionKey } from './signal'
import { ref } from 'vue'

const storageKey = 'cairn.fil.collapsed'
const defaultCollapsed: FilSectionKey[] = ['recent']
const sectionKeys = new Set<unknown>(['needs', 'unread', 'running', 'waiting', 'recent'])

function stored(): FilSectionKey[] {
  try {
    const value = JSON.parse(localStorage.getItem(storageKey) ?? 'null')
    return Array.isArray(value) ? value.filter((item): item is FilSectionKey => sectionKeys.has(item)) : [...defaultCollapsed]
  }
  catch {
    return [...defaultCollapsed]
  }
}

/** The Fil sections folded on this device; Recent starts folded so what needs action stays in view. */
export const collapsedFilSections = ref<FilSectionKey[]>(stored())

if (typeof window !== 'undefined') {
  window.addEventListener('storage', (event) => {
    if (event.key === null || event.key === storageKey)
      collapsedFilSections.value = stored()
  })
}

/** Shared Fil filter and scroll state so crossing the 640 px layout switch preserves them. */
export const filFilter = ref('')
export const filSearchOpen = ref(false)
export const filScrollTop = ref(0)

export function resetFilView() {
  filFilter.value = ''
  filSearchOpen.value = false
  filScrollTop.value = 0
}

export function toggleFilSection(key: FilSectionKey) {
  const collapse = !collapsedFilSections.value.includes(key)
  const latest = stored()
  const next = collapse
    ? (latest.includes(key) ? latest : [...latest, key])
    : latest.filter(item => item !== key)

  try {
    localStorage.setItem(storageKey, JSON.stringify(next))
  }
  catch {}

  collapsedFilSections.value = next
}
