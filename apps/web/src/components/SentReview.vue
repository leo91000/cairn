<script setup lang="ts">
import { computed } from 'vue'
import { FileCode, MessageSquareQuote } from '../icons'
import { sentReview } from '../sent-review'
import Icon from './Icon.vue'
import ReviewCode from './ReviewCode.vue'

const props = defineProps<{ text: string }>()
const review = computed(() => sentReview(props.text))
const labels = {
  turn: 'Turn',
  local: 'Uncommitted',
  branch: 'Branch',
  commit: 'Commit',
}
</script>

<template>
  <section
    v-if="review"
    :key="text"
    aria-label="Code review"
    class="grid w-132 grid-cols-1 max-w-full min-w-0 gap-3 text-sm wrap-anywhere"
  >
    <div class="grid gap-1">
      <div class="flex flex-wrap items-center gap-x-2 gap-y-1">
        <Icon :name="MessageSquareQuote" class="text-accent" />
        <strong class="text-base">Code review</strong>
        <span class="ml-auto text-xs text-muted">{{ review.summary }}</span>
      </div>
      <div class="flex flex-wrap items-center gap-x-2 text-xs text-muted">
        <bdi>{{ review.project }}</bdi> · {{ labels[review.comparison] }}
        <code :title="review.revision">{{ review.base.slice(0, 8) }}{{ review.base === review.head ? '' : ` → ${review.head.slice(0, 8)}` }}</code>
      </div>
    </div>
    <details
      v-for="[path, notes] in review.files"
      :key="path"
      open
      class="min-w-0 rounded-xl border border-line bg-canvas"
    >
      <summary class="cursor-pointer rounded-xl px-3 py-2.5 text-xs font-semibold hover:bg-hover">
        <Icon :name="FileCode" :size="14" class="mr-1 align-middle text-accent" />
        <bdi class="font-mono whitespace-pre-wrap">{{ path }}</bdi>
        <span class="ml-1 text-muted">({{ notes.length }})</span>
      </summary>
      <div v-for="(note, index) in notes" :key="index" class="border-t border-line">
        <div class="flex items-start gap-2 bg-inset px-3 py-2 font-mono text-xs">
          <span class="shrink-0 font-semibold" :class="note.side === 'old' ? 'text-danger' : 'text-success'">
            {{ note.side === 'old' ? 'Old' : 'New' }} L{{ note.line }}
          </span>
          <ReviewCode :path="path" :text="note.excerpt" class="min-w-0 wrap-anywhere whitespace-pre-wrap" />
        </div>
        <div dir="auto" class="px-3 py-2.5 text-base whitespace-pre-wrap">
          {{ note.comment }}
        </div>
      </div>
    </details>
  </section>
  <slot v-else />
</template>
