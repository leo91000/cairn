export function paletteRunsHighlightedCommand(event: KeyboardEvent) {
  return event.key === 'Enter' && !event.isComposing
    && !(event.target instanceof Element && event.target.closest('button, a[href]'))
}

export function paletteShortcutAllowed(document: Document, palette: HTMLDialogElement | null) {
  return Array.from(document.querySelectorAll('dialog[open], [role="dialog"][aria-modal="true"]'))
    .every(dialog => dialog === palette || !dialog.getClientRects().length)
}
