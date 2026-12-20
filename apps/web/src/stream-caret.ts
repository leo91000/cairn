import type { Ref } from 'vue'
import { onScopeDispose, ref, watch } from 'vue'
import { DURATION } from './motion'

/**
 * The caret at the end of a reply being written: `live` while it streams, then `ending` for a short
 * fade once it is complete. A reply that was already complete when shown has no caret, and reduced
 * motion removes it at once. Android draws the same caret in MarkdownTextView.
 */
export type StreamCaret = 'live' | 'ending' | undefined

export const CARET_FADE_MS = DURATION.quick

export function streamCaret(
  streaming: () => boolean,
  reducedMotion = () => matchMedia('(prefers-reduced-motion: reduce)').matches,
): Ref<StreamCaret> {
  const caret = ref<StreamCaret>(streaming() ? 'live' : undefined)
  let fading: ReturnType<typeof setTimeout> | undefined

  watch(streaming, (live) => {
    clearTimeout(fading)
    if (live) {
      caret.value = 'live'
      return
    }

    if (caret.value !== 'live' || reducedMotion()) {
      caret.value = undefined
      return
    }

    caret.value = 'ending'
    fading = setTimeout(() => caret.value = undefined, CARET_FADE_MS)
  }, { flush: 'sync' })
  onScopeDispose(() => clearTimeout(fading))

  return caret
}
