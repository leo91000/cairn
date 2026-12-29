<script setup lang="ts">
import type { ConversationGroup } from '../../../../packages/contracts/generated/typescript/ConversationGroup'
import type { OrganizationAction } from '../../../../packages/contracts/generated/typescript/OrganizationAction'
import type { QueueSort, QueueView } from '../conversation-organizer'
import type { FilItem } from '../signal'
import {
  computed,
  nextTick,
  onBeforeUnmount,
  ref,
  shallowRef,
  watch,
} from 'vue'
import { analytics } from '../analytics'
import { conversationQueue, sameObservation } from '../conversation-organizer'
import { restoreConversation, snoozeConversation } from '../dismissals'
import { markRead } from '../reads'
import { localDateTime, scheduledTimestamp } from '../schedule-time'
import { isUnread, tomorrowMorning } from '../signal'
import { date } from '../time'
import UiButton from './UiButton.vue'

const props = defineProps<{
  items: FilItem[]
  groups: ConversationGroup[]
  groupId: string
  changeGroup: (action: OrganizationAction) => Promise<boolean>
}>()
const emit = defineEmits<{ join: [to: string], busy: [busy: boolean] }>()
const view = ref<QueueView>('all')
const sort = ref<QueueSort>('priority')
const limit = ref(50)
const rows = shallowRef<FilItem[]>([])
const selected = shallowRef<FilItem[]>([])
const busy = ref(false)
const status = ref('')
const error = ref('')
const target = ref('')
const deadline = ref(localDateTime(tomorrowMorning()))
const action = ref<'read' | 'snooze' | 'restore' | 'attention' | 'quota' | 'add' | 'remove'>('read')
const snoozing = computed(() => ['snooze', 'attention', 'quota'].includes(action.value))
const editing = computed(() => ['add', 'remove'].includes(action.value))
const until = computed(() => scheduledTimestamp(deadline.value, Intl.DateTimeFormat().resolvedOptions().timeZone))
const shown = computed(() => rows.value.slice(0, limit.value))
const ids = computed(() => new Set(selected.value.map(item => item.chatId)))
const canRestore = computed(() => selected.value.every(item => item.kind === 'snoozed'))
const canRead = computed(() => selected.value.every(item => isUnread(item) || item.kind === 'snoozed'))
const canWait = computed(() => selected.value.every(item => item.quotaWait))
const controls = ref<HTMLElement>()
const following = computed(() => {
  const last = rows.value.findLastIndex(row => ids.value.has(row.chatId))
  return rows.value[last + 1]
})
let disposed = false
onBeforeUnmount(() => disposed = true)

function updateRows(refresh = false) {
  const prior = refresh ? [] : rows.value.map(row => row.chatId)
  rows.value = conversationQueue(props.items, view.value, sort.value, prior)
  if (refresh) {
    selected.value = []
    limit.value = 50
    status.value = ''
    error.value = ''
  }
  else if (!busy.value && selected.value.length) {
    const current = new Map(rows.value.map(item => [item.chatId, item]))
    const valid = selected.value.filter(item => sameObservation(item, current.get(item.chatId)))
    if (valid.length < selected.value.length) {
      selected.value = valid
      status.value = 'Changed conversations were deselected. Review the selection before continuing.'
    }
  }
}

watch([sort, view], () => updateRows(true), { immediate: true })
watch(() => props.items, () => updateRows())

function select(items: FilItem[]) {
  selected.value = items
  if (action.value === 'read' && !canRead.value)
    action.value = canRestore.value ? 'restore' : 'snooze'
  if (action.value === 'restore' && !canRestore.value)
    action.value = 'snooze'
  if (action.value === 'quota' && !canWait.value)
    action.value = 'attention'
  if (!target.value)
    target.value = props.groupId || props.groups[0]?.id || ''
  status.value = ''
  error.value = ''
}

function toggle(item: FilItem) {
  select(ids.value.has(item.chatId)
    ? selected.value.filter(row => row.chatId !== item.chatId)
    : [...selected.value, item])
}

async function apply() {
  const batch = selected.value
  if (busy.value || !batch.length)
    return
  const operation = action.value
  const time = until.value
  if (snoozing.value && (!time || time <= Date.now() || time > Date.now() + 30 * 86400000)) {
    error.value = 'Choose a time within the next 30 days.'
    return
  }

  const next = following.value
  const current = () => new Map(rows.value.map(row => [row.chatId, row]))
  const observed = current()
  if (batch.some(item => !sameObservation(item, observed.get(item.chatId)))) {
    updateRows()
    return
  }

  busy.value = true
  emit('busy', true)
  let count = 0
  try {
    if (operation === 'add' || operation === 'remove') {
      const ok = await props.changeGroup({ kind: operation, groupId: target.value, chatIds: batch.map(item => item.chatId) })
      if (!ok || disposed)
        return
      count = batch.length
    }
    else if (operation === 'read') {
      const ok = await markRead(batch.map(item => ({
        key: item.key,
        at: item.readAt ?? item.at,
        snoozedUntil: item.kind === 'snoozed' ? item.wakeAt : undefined,
        snoozeTrigger: item.snoozeTrigger,
      })))
      if (ok)
        count = batch.length
    }
    else {
      for (const item of batch) {
        if (disposed || !sameObservation(item, current().get(item.chatId)))
          break
        const ok = operation === 'restore'
          ? await restoreConversation(item.chatId, item.snoozeAt ?? item.at, item.wakeAt, item.snoozeTrigger)
          : await snoozeConversation(item.chatId, item.snoozeAt ?? item.at, time!, operation === 'snooze' ? undefined : operation)
        if (!ok)
          break
        count++
      }
    }

    if (disposed)
      return
    if (count && !editing.value)
      analytics.track('conversation_queue_processed', { action: operation, count })
    if (count < batch.length) {
      select(batch.slice(count))
      error.value = `Updated ${count} of ${batch.length}. Check the remaining selection before retrying.`
      return
    }

    // Only advance single actions, never a bulk operation. Keep the next observed
    // version selected so a new reply cannot be acknowledged by a second click.
    const advance = batch.length === 1 && !editing.value && next && sameObservation(next, current().get(next.chatId))
    select(advance ? [next] : [])
    status.value = advance ? 'Updated. Next conversation selected.' : `Updated ${count} ${count === 1 ? 'conversation' : 'conversations'}.`
    await nextTick()
    controls.value?.focus()
  }
  finally {
    busy.value = false
    emit('busy', false)
    updateRows()
  }
}
</script>

<template>
  <div class="grid grid-cols-1 gap-3 pt-2">
    <div class="grid grid-cols-2 items-center gap-2">
      <select v-model="view" aria-label="Queue" :disabled="busy">
        <option value="all">
          All conversations
        </option>
        <option value="needs">
          Needs you
        </option>
        <option value="unread">
          Unread
        </option>
        <option value="snoozed">
          Snoozed
        </option>
      </select>
      <select v-model="sort" aria-label="Sort conversations" :disabled="busy">
        <option value="priority">
          {{ view === 'snoozed' ? 'Due soonest' : 'Priority' }}
        </option>
        <option value="newest">
          Newest first
        </option>
        <option value="oldest">
          Oldest first
        </option>
        <option value="title">
          Title
        </option>
      </select>
    </div>
    <div ref="controls" tabindex="-1" class="flex flex-wrap items-center gap-2 text-xs">
      <strong class="mr-auto">{{ rows.length }} {{ rows.length === 1 ? 'conversation' : 'conversations' }}</strong>
      <UiButton
        v-if="following && selected.length <= 1"
        size="small"
        :disabled="busy"
        @click="select([following])"
      >
        {{ selected.length ? 'Select next' : 'Select first' }}
      </UiButton>
      <UiButton
        v-if="shown.length && !selected.length"
        size="small"
        :disabled="busy"
        @click="select(shown.slice(0, 200))"
      >
        Select {{ shown.length > 200 ? 'first 200' : 'shown' }}
      </UiButton>
      <UiButton
        v-if="selected.length"
        size="small"
        :disabled="busy"
        @click="select([])"
      >
        Clear selection
      </UiButton>
      <UiButton size="small" :disabled="busy" @click="updateRows(true)">
        Refresh order
      </UiButton>
    </div>
    <form v-if="selected.length" class="grid grid-cols-1 gap-2 rounded-xl bg-soft p-3" @submit.prevent="apply">
      <strong class="line-clamp-2 text-sm wrap-anywhere">{{ selected.length === 1 ? selected[0].title : `${selected.length} selected` }}</strong>
      <p v-if="selected.length === 1" class="line-clamp-3 text-xs wrap-anywhere text-muted">
        {{ selected[0].preview || selected[0].subtitle }}
      </p>
      <select v-model="action" aria-label="Selected action" :disabled="busy">
        <option value="read" :disabled="!canRead">
          Mark as read
        </option>
        <option value="snooze">
          Snooze until new activity
        </option>
        <option value="attention">
          Snooze until you’re needed
        </option>
        <option v-if="canWait" value="quota">
          Snooze until quota returns
        </option>
        <option value="restore" :disabled="!canRestore">
          Restore from snooze
        </option>
        <option value="add" :disabled="!groups.length">
          Add to group
        </option>
        <option value="remove" :disabled="!groups.length">
          Remove from group
        </option>
      </select>
      <label v-if="snoozing">Bring back by
        <input
          v-model="deadline"
          type="datetime-local"
          required
          :disabled="busy"
        >
        <small>Within the next 30 days, even if nothing changes.</small>
      </label>
      <select
        v-if="editing"
        v-model="target"
        aria-label="Target group"
        required
        :disabled="busy"
      >
        <option v-for="group in groups" :key="group.id" :value="group.id">
          {{ group.name }}
        </option>
      </select>
      <UiButton
        type="submit"
        size="small"
        variant="primary"
        :disabled="busy || (editing && !groups.some(group => target === group.id))"
      >
        {{ busy ? 'Saving…' : selected.length > 1 ? `Apply to ${selected.length}` : editing ? 'Apply' : 'Apply and advance' }}
      </UiButton>
    </form>
    <p v-if="status" role="status" class="text-sm text-accent">
      {{ status }}
    </p>
    <p v-if="error" role="alert" class="text-sm text-danger">
      {{ error }}
    </p>
    <p v-if="!rows.length" class="py-4 text-sm text-muted">
      Nothing here. Change the filters to see more conversations.
    </p>
    <ul class="grid grid-cols-1 gap-1">
      <li
        v-for="item in shown"
        :key="item.chatId"
        class="flex items-center rounded-xl hover:bg-hover"
        :class="{ 'bg-soft': ids.has(item.chatId) }"
      >
        <label class="shrink-0 p-3">
          <input
            type="checkbox"
            class="size-4! accent-primary"
            :disabled="busy || (!ids.has(item.chatId) && selected.length >= 200)"
            :aria-label="`Select “${item.title}”`"
            :checked="ids.has(item.chatId)"
            @change="toggle(item)"
          >
        </label>
        <button
          type="button"
          class="min-w-0 flex-1 p-2 text-left"
          :disabled="busy"
          @click="emit('join', item.to)"
        >
          <span class="flex items-baseline gap-2 text-sm">
            <span class="truncate" :class="{ 'font-bold': isUnread(item) }">{{ item.title }}</span>
            <span v-if="isUnread(item)" class="text-xs text-accent">Unread</span>
            <span class="ml-auto shrink-0 text-xs text-muted phone:hidden">{{ date(item.at) }}</span>
          </span>
          <span class="block truncate text-xs text-muted">{{ [item.agent, item.project, item.subtitle, item.kind === 'snoozed' && date(item.wakeAt)].filter(Boolean).join(' · ') }}</span>
        </button>
      </li>
    </ul>
    <UiButton
      v-if="rows.length > limit"
      size="small"
      :disabled="busy"
      @click="limit += 50"
    >
      More conversations
    </UiButton>
  </div>
</template>
