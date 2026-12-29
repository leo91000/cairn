<script setup lang="ts">
import type { Chat } from '../../../../packages/contracts/chats'
import type { ChatFollowup } from '../../../../packages/contracts/generated/typescript/ChatFollowup'
import { computed, ref } from 'vue'
import { updateChatFollowup } from '../../../../packages/contracts/generated/updateChatFollowup'
import { analytics } from '../analytics'
import { api } from '../api'
import { guardChatInput } from '../guard-chat-input'
import {
  CalendarClock,
  Clock,
  Pencil,
  X,
} from '../icons'
import { localDateTime, scheduledTimestamp, scheduleTimeFormatter } from '../schedule-time'
import Icon from './Icon.vue'
import Modal from './Modal.vue'
import UiButton from './UiButton.vue'

const props = defineProps<{ chat: Chat, disabled: boolean, readOnly: boolean }>()
const emit = defineEmits<{ scheduled: [chat: string, draft: string] }>()
const zone = Intl.DateTimeFormat().resolvedOptions().timeZone
const format = scheduleTimeFormatter(zone)
const editor = ref<{
  id: string
  revision?: string
  draft: string
  text: string
  date: string
}>()
const busy = ref(false)
const error = ref('')
const at = computed(() => editor.value && scheduledTimestamp(editor.value.date, zone))
const month = new Intl.DateTimeFormat('en', { month: 'short' })
const time = new Intl.DateTimeFormat(undefined, { hour: 'numeric', minute: '2-digit' })
const day = new Intl.DateTimeFormat('en', { weekday: 'long', month: 'short', day: 'numeric' })
const preset = ref(0)

function dueLabel(timestamp: number) {
  const date = new Date(timestamp)
  const today = new Date()
  const tomorrow = new Date(today)
  tomorrow.setDate(today.getDate() + 1)
  const label = date.toDateString() === today.toDateString() ? 'Today' : date.toDateString() === tomorrow.toDateString() ? 'Tomorrow' : day.format(date)
  return `${label} at ${time.format(date)}`
}

const items = computed(() => props.chat.followups ?? [])
const expanded = ref(false)

function later(hours: number) {
  return localDateTime(Math.ceil(Date.now() / 60000) * 60000 + hours * 3600000, zone)
}

function open(draft: string, item?: ChatFollowup) {
  error.value = ''
  preset.value = item ? 0 : 24
  editor.value = {
    id: item?.id ?? crypto.randomUUID(),
    revision: item?.revision,
    draft,
    text: item?.text ?? draft,
    date: item ? localDateTime(item.at, zone) : later(24),
  }
}

function choose(hours: number) {
  if (!editor.value)
    return
  preset.value = hours
  editor.value.date = later(hours)
}

defineExpose({ open })

async function change(action: 'schedule' | 'send' | 'cancel', item?: ChatFollowup) {
  const entry = item ?? editor.value
  if (busy.value || props.disabled || props.readOnly || !entry)
    return
  const chatId = props.chat.id
  busy.value = true
  error.value = ''
  try {
    await updateChatFollowup(api, {
      chatId,
      id: entry.id,
      revision: entry.revision,
      action,
      ...(action === 'schedule' ? { at: item?.at ?? at.value ?? undefined, text: entry.text } : {}),
    })
    analytics.track('conversation_followup_updated', { action, suggestion: !!item?.suggestion })
    if (!item && editor.value && !entry.revision)
      emit('scheduled', chatId, editor.value.draft)
    editor.value = undefined
  }
  catch (e) {
    error.value = (e as Error).message
  }
  finally {
    busy.value = false
  }
}
</script>

<template>
  <div
    v-if="items.length"
    class="mb-2 max-h-[30dvh] overflow-y-auto rounded-[20px] border border-line bg-surface text-sm shadow-sm"
    data-testid="chat-followups"
  >
    <article v-for="item in (expanded ? items : items.slice(0, 1))" :key="item.id" class="flex items-start gap-3 border-b border-line p-3 last:border-0">
      <div aria-hidden="true" class="w-11 shrink-0 overflow-hidden rounded-xl border border-line bg-soft text-center text-accent">
        <div class="bg-accent py-0.5 text-[10px] font-bold tracking-wider text-white uppercase">
          {{ month.format(item.at) }}
        </div>
        <div class="py-0.5 text-lg font-bold tabular-nums">
          {{ new Date(item.at).getDate() }}
        </div>
      </div>
      <div class="min-w-0 flex-1">
        <div class="flex flex-wrap items-center gap-x-2 gap-y-1">
          <time :datetime="new Date(item.at).toISOString()" :title="format(item.at)" class="font-semibold">{{ dueLabel(item.at) }}</time>
          <span class="rounded-full bg-soft px-2 py-0.5 text-[11px] font-semibold text-accent">
            {{ item.suggestion ? 'Suggested' : chat.paused ? 'Paused' : 'Scheduled' }}
          </span>
        </div>
        <div class="mt-1 whitespace-pre-wrap text-muted [overflow-wrap:anywhere]">
          {{ item.text }}
        </div>
        <div v-if="!readOnly" class="mt-2 flex flex-wrap items-center gap-1">
          <UiButton
            size="small"
            class="rounded-full! px-3!"
            :variant="item.suggestion ? 'primary' : 'default'"
            :disabled="disabled || busy"
            @click="item.suggestion && item.at <= Date.now() ? open('', item) : change(item.suggestion ? 'schedule' : 'send', item)"
          >
            {{ item.suggestion ? 'Schedule' : 'Send now' }}
          </UiButton>
          <button
            type="button"
            class="flex min-h-8 items-center gap-1.5 rounded-full px-2 font-semibold text-muted hover:bg-hover"
            :disabled="disabled || busy"
            @click="open('', item)"
          >
            <Icon :name="Pencil" :size="14" /> Edit
          </button>
          <button
            type="button"
            class="flex min-h-8 items-center gap-1 rounded-full px-2 text-muted hover:bg-hover hover:text-danger"
            :disabled="disabled || busy"
            @click="change('cancel', item)"
          >
            <Icon :name="X" :size="15" /> {{ item.suggestion ? 'Dismiss' : 'Cancel' }}
          </button>
        </div>
      </div>
    </article>
    <button
      v-if="items.length > 1"
      type="button"
      class="w-full py-2 text-xs font-semibold text-accent hover:bg-hover"
      :aria-expanded="expanded"
      @click="expanded = !expanded"
    >
      {{ expanded ? 'Show less' : `Show all (${items.length})` }}
    </button>
  </div>
  <p v-if="error && !editor" role="alert" class="text-danger">
    {{ error }}
  </p>
  <Modal
    v-if="editor"
    sheet
    title="Schedule message"
    @close="!busy && (editor = undefined)"
  >
    <form class="grid min-w-0 gap-4 p-6 phone:p-4" @submit.prevent="change('schedule')">
      <div class="flex items-center gap-3 rounded-2xl bg-soft p-4 text-accent">
        <Icon :name="CalendarClock" :size="24" />
        <div class="min-w-0">
          <div class="font-semibold">
            {{ at ? dueLabel(at) : 'Choose a time' }}
          </div>
          <div class="mt-0.5 truncate text-xs text-muted">
            {{ chat.title || chat.agentName }} · Once
          </div>
        </div>
      </div>
      <div class="grid grid-cols-3 gap-2">
        <UiButton
          v-for="hours in [1, 24, 168]"
          :key="hours"
          size="small"
          :aria-pressed="preset === hours"
          :class="preset === hours ? 'border-accent! bg-soft! text-accent!' : ''"
          :disabled="busy"
          @click="choose(hours)"
        >
          {{ hours === 1 ? 'In 1 hour' : hours === 24 ? 'In 24 hours' : 'In 1 week' }}
        </UiButton>
      </div>
      <label class="grid min-w-0 gap-2 text-sm font-semibold">
        <span class="flex flex-wrap items-center gap-1.5">Date and time
          <span class="ml-auto flex items-center gap-1 text-xs font-normal text-muted"><Icon :name="Clock" :size="14" />{{ zone }}</span>
        </span>
        <input
          v-model="editor.date"
          required
          :disabled="busy"
          type="datetime-local"
          class="min-w-0 font-normal"
          @input="preset = 0"
        >
      </label>
      <label class="grid gap-2 text-sm font-semibold">Message
        <textarea
          v-model="editor.text"
          required
          :disabled="busy"
          rows="3"
          maxlength="4000"
          placeholder="What should Cairn check?"
          class="w-full font-normal"
          @paste.capture="guardChatInput"
          @input.capture="guardChatInput"
        />
      </label>
      <p v-if="error || !at || at <= Date.now()" role="alert" class="text-sm text-danger">
        {{ error || 'Choose a future time.' }}
      </p>
      <UiButton type="submit" variant="primary" :disabled="busy || disabled || readOnly || !editor.text.trim() || !at || at <= Date.now()">
        <Icon :name="CalendarClock" :size="17" />Schedule message
      </UiButton>
    </form>
  </Modal>
</template>
