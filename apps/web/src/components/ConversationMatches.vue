<script setup lang="ts">
import type { SearchChatsInput } from '../../../../packages/contracts/generated/typescript/SearchChatsInput'
import type { SearchSource } from '../../../../packages/contracts/generated/typescript/SearchSource'
import type { FilItem } from '../signal'
import {
  computed,
  nextTick,
  ref,
  toRef,
  watch,
} from 'vue'
import { chatList } from '../chat-list'
import { anchorKey, matchingTitles } from '../conversation-organizer'
import { useConversationSearch } from '../conversation-search'
import { markRead } from '../reads'
import { isUnread } from '../signal'
import { date } from '../time'
import Modal from './Modal.vue'
import UiButton from './UiButton.vue'

const props = defineProps<{ criteria: SearchChatsInput, items: FilItem[], members?: string[] }>()
const emit = defineEmits<{ join: [to: string] }>()
const labels: Record<SearchSource, string> = {
  title: 'Title',
  agent: 'Reply',
  user: 'Message',
  plan: 'Plan',
}

const running = ref(false)
const {
  hits,
  nextCursor,
  selected,
  passage,
  newer,
  activityChanged,
  current,
  index,
  error,
  busy,
  load,
  refresh,
  back,
  next,
}
  = useConversationSearch(toRef(props, 'criteria'), toRef(props, 'items'), running, toRef(props, 'members'))

const titleLimit = ref(5)
const titles = computed(() => props.criteria.source ? [] : matchingTitles(props.items, props.criteria.query))
watch(() => props.criteria, () => titleLimit.value = 5)
const marker = ref<HTMLElement>()
const observed = ref<FilItem>()
const chat = computed(() => chatList.value.find(value => value.id === selected.value?.chatId))
watch(chat, (value) => {
  running.value = value?.status === 'running' || value?.status === 'queued'
})
const version = computed(() => {
  const value = chat.value
  return [value?.revision, value?.lastActivityAt, value?.updatedAt, value?.finishedAt, value?.pendingQuestions, value?.status].join('/')
})
const original = ref('')
watch(selected, () => {
  observed.value = current.value
  original.value = version.value
})
watch(version, (value) => {
  if (selected.value && value !== original.value)
    activityChanged()
})
watch(passage, async (hit) => {
  if (!hit)
    return
  await nextTick()
  marker.value?.scrollIntoView({ block: 'center' })
}, { flush: 'post' })

function acknowledge() {
  const item = observed.value
  if (item?.readAt)
    void markRead([{ key: item.key, at: item.readAt }])
}
</script>

<template>
  <div class="grid grid-cols-1 gap-1">
    <template v-if="titles.length">
      <h3 class="px-2 pt-2 text-xs font-semibold text-muted">
        Titles · {{ titles.length }}
      </h3>
      <button
        v-for="item in titles.slice(0, titleLimit)"
        :key="item.chatId"
        type="button"
        class="flex items-center gap-2 rounded-lg px-2 py-2 text-left text-sm hover:bg-hover"
        @click="emit('join', item.to)"
      >
        <span class="min-w-0 flex-1 truncate font-semibold">{{ item.title }}</span>
        <span class="text-xs text-accent">Open latest</span>
      </button>
      <UiButton v-if="titles.length > titleLimit" size="small" @click="titleLimit += 20">
        More titles
      </UiButton>
    </template>
    <h3 class="px-2 pt-3 text-xs font-semibold text-muted">
      {{ criteria.source === 'title' ? 'Matching titles' : 'Matching passages' }}
    </h3>
    <button
      v-for="hit in hits"
      :key="anchorKey(hit.anchor)"
      type="button"
      class="grid grid-cols-1 gap-1 rounded-xl p-2 text-left text-sm hover:bg-hover"
      data-testid="search-hit"
      @click="load(hit.anchor)"
    >
      <span class="flex items-baseline gap-2">
        <span class="shrink-0 text-xs text-accent">{{ labels[hit.anchor.source] }}</span>
        <strong class="min-w-0 truncate">{{ hit.title || 'New conversation' }}</strong>
      </span>
      <span class="wrap-anywhere">{{ hit.before }}<mark>{{ hit.matched }}</mark>{{ hit.after }}</span>
    </button>
    <p v-if="busy && !selected" role="status" class="p-3 text-sm text-muted">
      Searching…
    </p>
    <p v-else-if="error && !selected" role="alert" class="p-3 text-sm text-danger">
      {{ error }}
      <UiButton v-if="[...criteria.query].length <= 200" size="small" @click="refresh">
        Search again
      </UiButton>
    </p>
    <UiButton
      v-else-if="nextCursor"
      size="small"
      :disabled="busy"
      @click="load()"
    >
      Load more results
    </UiButton>
    <p v-else-if="!hits.length && !selected" class="p-3 text-sm text-muted">
      {{ criteria.source === 'title' ? 'No matching titles.' : 'No matching passages.' }}
    </p>
  </div>
  <Modal
    v-if="selected"
    title="Read passage"
    wide
    @close="back"
  >
    <div class="flex max-h-[65dvh] flex-col gap-3 p-5 phone:px-3">
      <div class="flex flex-wrap items-center gap-2">
        <UiButton size="small" @click="back">
          Back to results
        </UiButton>
        <UiButton
          v-if="index > 0"
          size="small"
          :disabled="busy"
          @click="load(hits[index - 1].anchor)"
        >
          Previous match
        </UiButton>
        <UiButton
          v-if="index >= 0 && (index + 1 < hits.length || nextCursor)"
          size="small"
          :disabled="busy"
          @click="next"
        >
          {{ index + 1 < hits.length ? 'Next match' : 'Find next match' }}
        </UiButton>
      </div>
      <p v-if="error" role="alert" class="text-sm text-danger">
        {{ error }}
        <UiButton size="small" @click="refresh">
          Search again
        </UiButton>
      </p>
      <p v-if="busy" role="status" class="text-sm text-muted">
        Loading…
      </p>
      <template v-if="passage && current">
        <div>
          <h3 class="truncate text-base font-semibold">
            {{ current.title }}
          </h3>
          <span class="text-xs text-muted">{{ labels[passage.anchor.source] }} · {{ date(passage.updatedAt) }}</span>
        </div>
        <article
          class="min-h-16 overflow-auto overscroll-contain rounded-lg bg-canvas px-3 py-4 text-sm leading-relaxed whitespace-pre-wrap wrap-anywhere"
          tabindex="0"
          data-testid="search-passage"
        >
          {{ passage.before }}<mark ref="marker">{{ passage.matched }}</mark>{{ passage.after }}
        </article>
        <div class="flex flex-wrap items-center justify-end gap-2">
          <span v-if="newer || version !== original" role="status" class="mr-auto text-xs text-accent">New activity</span>
          <UiButton
            v-if="observed && isUnread(observed) && isUnread(current) && observed.readAt === current.readAt"
            size="small"
            @click="acknowledge"
          >
            Mark as read
          </UiButton>
          <UiButton size="small" variant="primary" @click="emit('join', current.to)">
            Join latest
          </UiButton>
        </div>
      </template>
    </div>
  </Modal>
</template>

<style scoped>
mark {
  border-radius: 3px;
  background: var(--color-primary);
  color: var(--color-on-primary);
}
</style>
