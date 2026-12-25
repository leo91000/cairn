import { computed, ref, watch } from 'vue'

/**
 * What the space beside a conversation holds. Only one thing has it at a time, except that a
 * subagent opened from the panel keeps the panel underneath, and closing it leads back there.
 */
type SideOccupant
  = | { kind: 'panel' }
    | { kind: 'subagent', id: string, overPanel: boolean }
    | { kind: 'questions' }

interface SideControls {
  /** The side questions own their open state: they open from a reply as well as from the panel. */
  questionsOpen: () => boolean
  closeQuestions: () => void
  closeFiles: () => void
}

export function useConversationSide({ questionsOpen, closeQuestions, closeFiles }: SideControls) {
  const occupant = ref<SideOccupant | null>(null)
  // A file covers the occupant without replacing it.
  const fileBeside = ref(false)
  const panelOpen = computed(() => occupant.value?.kind === 'panel' || (occupant.value?.kind === 'subagent' && occupant.value.overPanel))
  const openedSubagent = computed(() => occupant.value?.kind === 'subagent' ? occupant.value.id : null)
  const sideOpen = computed(() => occupant.value?.kind === 'questions')

  function uncover() {
    if (fileBeside.value)
      closeFiles()
  }

  watch(questionsOpen, (open) => {
    if (open) {
      uncover()
      occupant.value = { kind: 'questions' }
    }
    else if (sideOpen.value) {
      occupant.value = null
    }
  }, { flush: 'sync' })

  function openPanel() {
    occupant.value = { kind: 'panel' }
  }

  /** Closes the panel, leaving a subagent opened over it. */
  function closePanel() {
    if (occupant.value?.kind === 'panel')
      occupant.value = null
    else if (occupant.value?.kind === 'subagent')
      occupant.value.overPanel = false
  }

  /** Opens or closes the side, and tells whether the panel now shows. Under a file, brings back what it covered. */
  function toggle() {
    const covered = fileBeside.value
    uncover()

    if (sideOpen.value) {
      if (!covered)
        closeQuestions()
      return false
    }

    if (covered && openedSubagent.value)
      return false

    occupant.value = covered || !panelOpen.value ? { kind: 'panel' } : null
    return panelOpen.value
  }

  function openSubagent(id: string) {
    if (sideOpen.value)
      closeQuestions()
    uncover()
    occupant.value = { kind: 'subagent', id, overPanel: panelOpen.value }
  }

  function closeSubagent() {
    if (occupant.value?.kind === 'subagent')
      occupant.value = occupant.value.overPanel ? { kind: 'panel' } : null
  }

  function clear() {
    if (sideOpen.value)
      closeQuestions()
    occupant.value = null
  }

  return {
    panelOpen,
    openedSubagent,
    sideOpen,
    fileBeside,
    uncover,
    openPanel,
    closePanel,
    toggle,
    openSubagent,
    closeSubagent,
    clear,
  }
}
