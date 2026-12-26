<script setup lang="ts">
import type { Chat } from '../../../../packages/contracts/chats'
import type { ChatFollowup } from '../../../../packages/contracts/generated/typescript/ChatFollowup'
import { computed, ref } from 'vue'
import { updateChatFollowup } from '../../../../packages/contracts/generated/updateChatFollowup'
import { analytics } from '../analytics'
import { api } from '../api'
import { CalendarClock } from '../icons'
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
const items = computed(() => props.chat.followups ?? [])
const expanded = ref(false)

function later(hours: number) {
  return localDateTime(Math.ceil(Date.now() / 60000) * 60000 + hours * 3600000, zone)
}

function open(draft: string, item?: ChatFollowup) {
  error.value = ''
  editor.value = {
    id: item?.id ?? crypto.randomUUID(),
    revision: item?.revision,
    draft,
    text: item?.text ?? draft,
    date: item ? localDateTime(item.at, zone) : later(24),
  }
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
  <div v-if="items.length" class="mb-2 max-h-[28dvh] overflow-y-auto rounded-2xl border border-line bg-surface px-4 text-sm" data-testid="chat-followups">
    <article v-for="item in (expanded ? items : items.slice(0, 1))" :key="item.id" class="border-b border-line py-3 last:border-0">
      <div class="flex flex-wrap items-center gap-2 font-semibold text-accent">
        <Icon :name="CalendarClock" :size="16" />
        {{ item.suggestion ? 'Suggested' : chat.paused ? 'Paused' : 'Scheduled' }} · {{ format(item.at) }}
        <button
          v-if="items.length > 1 && item === items[0]"
          type="button"
          class="ml-auto text-xs"
          :aria-expanded="expanded"
          @click="expanded = !expanded"
        >
          {{ expanded ? 'Show less' : `Show all (${items.length})` }}
        </button>
      </div>
      <p class="my-1! whitespace-pre-wrap [overflow-wrap:anywhere]">
        {{ item.text }}
      </p>
      <div v-if="!readOnly" class="flex flex-wrap gap-x-4 font-semibold">
        <button
          type="button"
          class="min-h-8 text-accent"
          :disabled="disabled || busy"
          @click="item.suggestion && item.at <= Date.now() ? open('', item) : change(item.suggestion ? 'schedule' : 'send', item)"
        >
          {{ item.suggestion ? 'Schedule' : 'Send now' }}
        </button>
        <button
          type="button"
          class="min-h-8"
          :disabled="disabled || busy"
          @click="open('', item)"
        >
          Edit
        </button>
        <button
          type="button"
          class="min-h-8 text-muted"
          :disabled="disabled || busy"
          @click="change('cancel', item)"
        >
          {{ item.suggestion ? 'Dismiss' : 'Cancel' }}
        </button>
      </div>
    </article>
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
      <label class="grid gap-2 text-sm font-semibold">Message
        <textarea
          v-model="editor.text"
          required
          :disabled="busy"
          rows="3"
          maxlength="4000"
          class="w-full font-normal"
        />
      </label>
      <div class="flex flex-wrap gap-2">
        <UiButton
          v-for="hours in [1, 24, 168]"
          :key="hours"
          size="small"
          :disabled="busy"
          @click="editor.date = later(hours)"
        >
          {{ hours === 1 ? 'In 1 hour' : hours === 24 ? 'In 24 hours' : 'In 1 week' }}
        </UiButton>
      </div>
      <label class="grid min-w-0 gap-2 text-sm font-semibold">Date and time · {{ zone }}
        <input
          v-model="editor.date"
          required
          :disabled="busy"
          type="datetime-local"
          class="min-w-0 font-normal"
        >
      </label>
      <p class="text-sm text-muted">
        Cairn will send this message once in this conversation. You can keep chatting until then.
      </p>
      <p v-if="error || !at || at <= Date.now()" role="alert" class="text-sm text-danger">
        {{ error || 'Choose a future time.' }}
      </p>
      <UiButton type="submit" variant="primary" :disabled="busy || disabled || readOnly || !editor.text.trim() || !at || at <= Date.now()">
        <Icon :name="CalendarClock" :size="17" />Schedule message
      </UiButton>
    </form>
  </Modal>
</template>
