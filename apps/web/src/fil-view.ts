import type { FilSectionKey } from './signal'
import { ref } from 'vue'
import { rememberWorkspacePath } from './beacon-location'

const storageKey = 'cairn.fil.collapsed'
const defaultCollapsed: FilSectionKey[] = ['recent']
const sectionKeys = new Set<unknown>(['needs', 'unread', 'running', 'waiting', 'recent'])
let storageWriteFailed = false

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
    if (event.key === null || event.key === storageKey) {
      storageWriteFailed = false
      collapsedFilSections.value = stored()
    }
  })
}

export interface FilFilterSelection {
  start: number
  end: number
  direction: 'forward' | 'backward' | 'none'
}

/** Shared Fil filter and scroll state so crossing the 640 px layout switch preserves them. */
export const filFilter = ref('')
export const filSearchOpen = ref(false)
export const filSearchFocused = ref(false)
export const filSearchSelection = ref<FilFilterSelection | null>(null)
export const filScrollTop = ref(0)

export function resetFilView() {
  filFilter.value = ''
  filSearchOpen.value = false
  filSearchFocused.value = false
  filSearchSelection.value = null
  filScrollTop.value = 0
  rememberWorkspacePath('/')
}

export function setFilSectionCollapsed(key: FilSectionKey, collapse: boolean) {
  const base = storageWriteFailed ? collapsedFilSections.value : stored()
  const next = collapse
    ? (base.includes(key) ? base : [...base, key])
    : base.filter(item => item !== key)

  try {
    localStorage.setItem(storageKey, JSON.stringify(next))
    storageWriteFailed = false
  }
  catch {
    storageWriteFailed = true
  }

  collapsedFilSections.value = next
}

export function toggleFilSection(key: FilSectionKey) {
  setFilSectionCollapsed(key, !collapsedFilSections.value.includes(key))
}
