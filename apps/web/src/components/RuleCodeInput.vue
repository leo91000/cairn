<script setup lang="ts">
import {
  computed,
  nextTick,
  onUpdated,
  ref,
} from 'vue'
import { highlight, highlightLimit } from '../highlight-core'
import { handlerSignatures } from '../rule-code'
import { changedLines } from '../rule-diff'

const props = defineProps<{
  handler: boolean
  /** The code being edited, to mark the lines that differ from it. */
  original?: string
}>()
const emit = defineEmits<{ check: [] }>()
const code = defineModel<string>({ required: true })
const input = ref<HTMLTextAreaElement>()
const mirror = ref<HTMLElement>()
const margin = ref<HTMLElement>()
const composing = ref(false)

const caret = ref(-1)
const prefix = computed(() => {
  if (!props.handler || composing.value || caret.value < 0 || /[\w$]/.test(code.value[caret.value] ?? ''))
    return null
  return /\bcairn\.([a-z]*)$/i.exec(code.value.slice(Math.max(0, caret.value - 32), caret.value))?.[1] ?? null
})
const completions = computed(() => prefix.value === null
  ? []
  : handlerSignatures
      .map(signature => signature.slice('await cairn.'.length).split('(')[0])
      .filter(name => name.startsWith(prefix.value ?? '') && name !== prefix.value))

function updateCaret() {
  const field = input.value
  caret.value = field && field.selectionStart === field.selectionEnd ? field.selectionStart : -1
}

async function complete(name: string) {
  if (prefix.value === null)
    return
  const start = caret.value - prefix.value.length
  const suffix = code.value.slice(caret.value)
  code.value = code.value.slice(0, start) + name + (suffix.startsWith('(') ? '' : '()') + suffix
  const position = start + name.length + 1
  caret.value = -1
  await nextTick()
  input.value?.focus()
  input.value?.setSelectionRange(position, position)
}

// The native field owns selection, undo, IME and accessibility. During
// composition the DOM may already contain text that v-model hasn't received.
const html = computed(() => {
  const source = code.value
  if (composing.value || source.length > highlightLimit || source.includes('\0'))
    return ''

  // Fractional glyph rounding accumulates at token boundaries, even on
  // short lines at some zoom levels. Highlight.js escapes source '<', so
  // each literal '<' in its output starts an opening or closing tag.
  const markup = highlight(source, 'javascript')
  const maxBoundaries = 48
  for (const line of markup.split('\n')) {
    if (line.split('<').length - 1 > maxBoundaries)
      return ''
  }

  return markup
})

const numbers = computed(() => Array.from({ length: code.value.split('\n').length }, (_, index) => index + 1).join('\n'))
const changed = computed(() => props.original === undefined || composing.value ? [] : changedLines(props.original, code.value))

function syncScroll() {
  if (!input.value)
    return
  if (mirror.value)
    mirror.value.style.transform = `translate(${-input.value.scrollLeft}px, ${-input.value.scrollTop}px)`
  if (margin.value)
    margin.value.style.transform = `translateY(${-input.value.scrollTop}px)`
}

onUpdated(syncScroll)
</script>

<template>
  <div v-if="completions.length" class="flex flex-wrap gap-2 px-4 py-2">
    <button
      v-for="name in completions"
      :key="name"
      type="button"
      class="rounded-lg bg-hover px-2 py-1 font-mono text-xs"
      @click="complete(name)"
    >
      {{ name }}()
    </button>
  </div>
  <div class="relative min-h-80 flex-1 @min-[820px]/editor:min-h-28 overflow-clip">
    <div ref="margin" aria-hidden="true" class="pointer-events-none absolute inset-x-0 top-0 select-none">
      <span
        v-for="{ line, count } in changed"
        :key="line"
        data-changed-lines
        class="absolute inset-x-0 border-l-3 border-success bg-success-surface/25"
        :style="{ top: `calc(1rem + ${line} * 1.5rem)`, height: `${count * 1.5}rem` }"
      />
      <div class="numbers relative w-14 pr-3.5 text-right whitespace-pre text-muted phone:w-10 phone:pr-2">
        {{ numbers }}
      </div>
    </div>
    <div class="absolute inset-y-0 right-0 left-14 overflow-clip phone:left-10">
      <pre
        v-if="html"
        ref="mirror"
        aria-hidden="true"
        class="pointer-events-none absolute inset-0 m-0 select-none whitespace-pre text-ink forced-colors:hidden [&_.hljs-comment]:not-italic!"
        v-html="html"
      />
      <textarea
        ref="input"
        v-model="code"
        aria-label="Rule code"
        wrap="off"
        autocomplete="off"
        autocapitalize="off"
        spellcheck="false"
        class="absolute inset-0 size-full resize-none rounded-none! border-0! bg-transparent! caret-ink focus-visible:inset-focus-ring"
        :class="html ? 'text-transparent selection:text-ink forced-colors:text-ink' : 'text-ink'"
        @input="updateCaret"
        @click="updateCaret"
        @keyup="updateCaret"
        @select="updateCaret"
        @scroll="syncScroll"
        @compositionstart="composing = true"
        @compositionend="composing = false"
        @change="composing = false"
        @keydown.ctrl.enter.prevent="emit('check')"
        @keydown.meta.enter.prevent="emit('check')"
      />
    </div>
  </div>
</template>

<style scoped>
/* Keep glyphs and tabs on the same grid as the native caret at every breakpoint. */
pre, textarea, .numbers {
  padding-block: 1rem;
  font: 0.875rem/1.5rem var(--font-mono);
  font-variant-ligatures: none;
  tab-size: 2;
}
pre, textarea { padding-inline: 0.25rem 1rem; }
</style>
