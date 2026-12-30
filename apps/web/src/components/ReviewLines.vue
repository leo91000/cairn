<script setup lang="ts">
import type { ReviewLine } from '../code-review'
import {
  computed,
  onBeforeUnmount,
  onMounted,
  ref,
} from 'vue'
import { reviewHighlight } from '../review-highlight'

const props = defineProps<{
  path: string
  lines: ReviewLine[]
  disabled: boolean
  annotated: Set<string>
}>()
defineEmits<{ annotate: [side: 'old' | 'new', line: ReviewLine] }>()

// Each keyed page is immutable. Keep all its text searchable, but only
// tokenize rows as they approach the viewport. Discard tokens on page change.
const rows = ref<HTMLElement>()
let observer: IntersectionObserver | undefined
onMounted(() => {
  if (!rows.value || typeof IntersectionObserver === 'undefined')
    return

  observer = new IntersectionObserver((entries) => {
    for (const { target, isIntersecting } of entries) {
      if (!isIntersecting || !observer)
        continue
      observer.unobserve(target)
      const html = reviewHighlight(props.path, target.textContent ?? '')
      if (html)
        target.innerHTML = html
    }
  }, { root: rows.value.parentElement, rootMargin: '160px' })
  for (const code of rows.value.querySelectorAll('code'))
    observer.observe(code)
})
onBeforeUnmount(() => {
  observer?.disconnect()
  observer = undefined
})

const breaks = computed(() => props.lines.map((line, i) => {
  const previous = props.lines[i - 1]
  return previous && ((line.oldLine && previous.oldLine && line.oldLine !== previous.oldLine + 1)
    || (line.newLine && previous.newLine && line.newLine !== previous.newLine + 1))
}))
</script>

<template>
  <div ref="rows" class="min-w-max font-mono text-xs">
    <template v-for="(row, index) in lines" :key="index">
      <div v-if="breaks[index]" class="border-y border-line bg-variant px-4 py-1 text-muted">
        …
      </div>
      <div
        class="flex min-h-7 items-stretch leading-7 phone:min-h-10 phone:leading-10"
        :class="row.oldLine == null ? 'bg-success-surface text-success' : row.newLine == null ? 'bg-danger-surface text-danger' : 'bg-inset text-muted'"
      >
        <div class="sticky left-0 flex shrink-0 bg-inherit">
          <button
            v-for="side in (['old', 'new'] as const)"
            :key="side"
            :aria-label="row[`${side}Line`] ? `Comment on ${side} line ${row[`${side}Line`]}` : undefined"
            :aria-hidden="!row[`${side}Line`]"
            :disabled="disabled || !row[`${side}Line`]"
            :class="{ 'bg-accent/15 font-bold text-accent': annotated.has(side + row[`${side}Line`]) }"
            class="w-14 shrink-0 phone:w-11 border-r border-line text-center select-none enabled:hover:bg-primary enabled:hover:text-on-primary focus-visible:-outline-offset-2"
            @click="$emit('annotate', side, row)"
          >
            <span v-if="annotated.has(side + row[`${side}Line`])" title="Saved draft">•</span>{{ row[`${side}Line`] }}
          </button>
          <span class="w-6 shrink-0 phone:w-4 text-center select-none">{{ row.oldLine == null ? '+' : row.newLine == null ? '−' : '' }}</span>
        </div>
        <code dir="ltr" class="pr-4 whitespace-pre text-ink">{{ row.text }}</code>
      </div>
    </template>
  </div>
</template>
