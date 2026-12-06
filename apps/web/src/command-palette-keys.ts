export function paletteRunsHighlightedCommand(event: KeyboardEvent) {
  return event.key === 'Enter' && !event.isComposing
    && !(event.target instanceof Element && event.target.closest('button, a[href]'))
}
