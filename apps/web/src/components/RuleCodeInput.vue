<script setup lang="ts">
import { computed, onUpdated, ref } from 'vue'
import { highlight, highlightLimit } from '../highlight-core'

const emit = defineEmits<{ check: [] }>()
const code = defineModel<string>({ required: true })
const input = ref<HTMLTextAreaElement>()
const mirror = ref<HTMLElement>()
const composing = ref(false)

// The native field owns selection, undo, IME and accessibility. During
// composition the DOM may already contain text that v-model hasn't received.
const html = computed(() => composing.value || code.value.length > highlightLimit
  ? ''
  : highlight(code.value, 'javascript'))

function syncScroll() {
  if (input.value && mirror.value)
    mirror.value.style.transform = `translate(${-input.value.scrollLeft}px, ${-input.value.scrollTop}px)`
}

onUpdated(syncScroll)
</script>

<template>
  <div class="relative min-h-56 flex-1 overflow-clip">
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
      class="absolute inset-0 size-full resize-none rounded-none! border-0! bg-transparent! caret-ink focus-visible:outline-accent"
      :class="html ? 'text-transparent selection:text-ink forced-colors:text-ink' : 'text-ink'"
      @scroll="syncScroll"
      @compositionstart="composing = true"
      @compositionend="composing = false"
      @keydown.ctrl.enter.prevent="emit('check')"
      @keydown.meta.enter.prevent="emit('check')"
    />
  </div>
</template>

<style scoped>
/* Keep glyphs and tabs on the same grid as the native caret at every breakpoint. */
pre, textarea {
  padding: 1rem;
  font: 0.875rem/1.5rem var(--font-mono);
  font-variant-ligatures: none;
  tab-size: 2;
}
</style>
