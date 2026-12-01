import type { FilSectionKey } from './signal'
import { ref } from 'vue'
import { rememberWorkspacePath } from './beacon-location'

const legacyStorageKey = 'cairn.fil.collapsed'
const sectionKeyPrefix = 'cairn.fil.collapsed.'
const sectionKeys: FilSectionKey[] = ['needs', 'unread', 'running', 'waiting', 'recent']
const sectionKeySet = new Set<unknown>(sectionKeys)
const defaultCollapsed = new Set<FilSectionKey>(['recent'])

function legacyCollapsed(): Set<FilSectionKey> | null {
  try {
    const raw = localStorage.getItem(legacyStorageKey)
    if (raw === null)
      return null
    const value = JSON.parse(raw)
    return Array.isArray(value)
      ? new Set(value.filter((item): item is FilSectionKey => sectionKeySet.has(item)))
      : null
  }
  catch {
    return null
  }
}

function migrateLegacyIfNeeded() {
  const legacy = legacyCollapsed()
  if (!legacy)
    return
  try {
    for (const key of sectionKeys) {
      if (localStorage.getItem(`${sectionKeyPrefix}${key}`) === null)
        localStorage.setItem(`${sectionKeyPrefix}${key}`, legacy.has(key) ? '1' : '0')
    }

    localStorage.removeItem(legacyStorageKey)
  }
  catch {}
}

function readSectionCollapsed(key: FilSectionKey, fallback: Set<FilSectionKey>): boolean {
  try {
    const value = localStorage.getItem(`${sectionKeyPrefix}${key}`)
    if (value === '1')
      return true
    if (value === '0')
      return false
  }
  catch {}

  return fallback.has(key)
}

function stored(): FilSectionKey[] {
  migrateLegacyIfNeeded()
  const fallback = legacyCollapsed() ?? defaultCollapsed
  return sectionKeys.filter(key => readSectionCollapsed(key, fallback))
}

/** The Fil sections folded on this device; Recent starts folded so what needs action stays in view. */
export const collapsedFilSections = ref<FilSectionKey[]>(stored())

if (typeof window !== 'undefined') {
  window.addEventListener('storage', (event) => {
    if (event.key === null || event.key === legacyStorageKey || event.key.startsWith(sectionKeyPrefix))
      collapsedFilSections.value = stored()
  })
}

export interface FilFilterSelection {
  start: number
  end: number
  direction: 'forward' | 'backward' | 'none'
}

export interface FilScrollAnchor {
  key: string
  offset: number
}

/** Shared Fil filter and scroll state so crossing the 640 px layout switch preserves them. */
export const filFilter = ref('')
export const filSearchOpen = ref(false)
export const filSearchFocused = ref(false)
export const filSearchSelection = ref<FilFilterSelection | null>(null)
export const filScrollTop = ref(0)
export const filScrollAnchor = ref<FilScrollAnchor | null>(null)

export function resetFilView() {
  filFilter.value = ''
  filSearchOpen.value = false
  filSearchFocused.value = false
  filSearchSelection.value = null
  filScrollTop.value = 0
  filScrollAnchor.value = null
  rememberWorkspacePath('/')
}

export function setFilSectionCollapsed(key: FilSectionKey, collapse: boolean) {
  migrateLegacyIfNeeded()
  try {
    localStorage.setItem(`${sectionKeyPrefix}${key}`, collapse ? '1' : '0')
    collapsedFilSections.value = stored()
    return
  }
  catch {}

  collapsedFilSections.value = collapse
    ? (collapsedFilSections.value.includes(key) ? collapsedFilSections.value : [...collapsedFilSections.value, key])
    : collapsedFilSections.value.filter(item => item !== key)
}

export function toggleFilSection(key: FilSectionKey) {
  setFilSectionCollapsed(key, !collapsedFilSections.value.includes(key))
}
