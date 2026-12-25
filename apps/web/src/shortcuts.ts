import { onBeforeUnmount, onMounted } from 'vue'

/** Single-key shortcuts never fire while the user types in a field. */
export function typingTarget(target: EventTarget | null) {
  return target instanceof HTMLElement && (target.isContentEditable || ['INPUT', 'TEXTAREA', 'SELECT'].includes(target.tagName) || !!target.closest('[role="combobox"], [role="listbox"]'))
}

export function isSaveShortcut(event: KeyboardEvent) {
  return (event.metaKey || event.ctrlKey) && !event.altKey && !event.shiftKey && event.key.toLowerCase() === 's'
}

/** Saves the page from the keyboard. An open dialog keeps its own keys, and a page with nothing to save the browser's. */
export function useSaveShortcut(canSave: () => boolean, save: () => unknown) {
  function onKeydown(event: KeyboardEvent) {
    if (!isSaveShortcut(event) || document.querySelector('dialog:modal') || !canSave())
      return

    event.preventDefault()
    void save()
  }

  onMounted(() => window.addEventListener('keydown', onKeydown))
  onBeforeUnmount(() => window.removeEventListener('keydown', onKeydown))
}

export const modifier = /Mac|iPhone|iPad/.test(navigator.platform) ? '⌘' : 'Ctrl'

export const shortcutGroups: Array<{ title: string, items: Array<{ keys: string[], label: string }> }> = [
  {
    title: 'Anywhere',
    items: [
      { keys: [modifier, 'K'], label: 'Search and run commands' },
      { keys: ['C'], label: 'New conversation' },
      { keys: ['G', 'F'], label: 'Go to the Fil' },
      { keys: ['G', 'A'], label: 'Go to Agents' },
      { keys: ['G', 'R'], label: 'Go to Rules' },
      { keys: ['G', 'P'], label: 'Go to Space' },
      { keys: ['G', 'S'], label: 'Go to Settings' },
      { keys: ['?'], label: 'Show these shortcuts' },
    ],
  },
  {
    title: 'Fil',
    items: [
      { keys: ['J'], label: 'Next item' },
      { keys: ['K'], label: 'Previous item' },
      { keys: ['Enter'], label: 'Open the selected item' },
      { keys: ['E'], label: 'Mark the focused or open conversation as read' },
      { keys: ['/'], label: 'Filter the Fil' },
    ],
  },
  {
    title: 'Conversation',
    items: [
      { keys: ['R'], label: 'Reply' },
      { keys: ['Enter'], label: 'Send, steering while the agent works' },
      { keys: ['Shift', 'Enter'], label: 'New line' },
      { keys: ['Alt', 'Enter'], label: 'Send after this turn' },
      { keys: ['Esc'], label: 'Leave the message field' },
    ],
  },
]
