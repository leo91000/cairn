<script setup lang="ts">
import type { ChatView } from '../../../../packages/contracts/chats'
import {
  computed,
  onBeforeUnmount,
  onMounted,
  ref,
  useId,
} from 'vue'
import { canUseAgent } from '../agent-use'
import { state } from '../api'
import { waitTarget } from '../chat-wait'
import { drawerSwipe, useDrawerViewport } from '../conversation-drawers'
import { continuesGoal } from '../goal'
import {
  Clock,
  Hourglass,
  Plus,
  Search,
  Target,
  Trash2,
  X,
} from '../icons'
import { exclusiveSuspensionLabel, isExclusivelySuspended } from '../run-status'
import { iconButton } from '../ui'
import { chatPath } from '../workspace-links'
import ConversationDeletion from './ConversationDeletion.vue'
import Icon from './Icon.vue'

// The anchor is resolved when used: a breakpoint change can hide the trigger that opened it.
const props = defineProps<{ chats: ChatView[], selected?: string, anchor?: () => HTMLElement | undefined }>()
const emit = defineEmits<{ close: [], create: [event: MouseEvent], deleted: [id: string] }>()
const dialog = ref<HTMLDialogElement>()
const query = ref('')
const confirmation = ref<ChatView>()

const titleId = useId()
const previous = document.activeElement as HTMLElement | null
const groups = computed(() => {
  const today = new Date()
  today.setHours(0, 0, 0, 0)
  const yesterday = new Date(today)
  yesterday.setDate(today.getDate() - 1)
  const filtered = props.chats.filter(chat => `${chat.title} ${chat.agentName} ${chat.projectName ?? ''}`.toLocaleLowerCase().includes(query.value.trim().toLocaleLowerCase()))
  return [
    { title: 'Today', chats: filtered.filter(chat => chat.updatedAt >= +today) },
    { title: 'Yesterday', chats: filtered.filter(chat => chat.updatedAt >= +yesterday && chat.updatedAt < +today) },
    { title: 'Earlier', chats: filtered.filter(chat => chat.updatedAt < +yesterday) },
  ].map(group => ({ ...group, chats: group.chats.toSorted((a, b) => b.updatedAt - a.updatedAt) })).filter(group => group.chats.length)
})

useDrawerViewport(dialog)
const swipe = drawerSwipe((direction) => {
  if (direction === 'left' && !confirmation.value)
    emit('close')
})

onMounted(() => dialog.value?.showModal())
onBeforeUnmount(() => {
  dialog.value?.close()
  const target = props.anchor?.() ?? previous
  target?.focus({ preventScroll: true })
})

function time(timestamp: number) {
  const date = new Date(timestamp)
  return date.toLocaleDateString() === new Date().toLocaleDateString()
    ? date.toLocaleTimeString([], { hour: '2-digit', minute: '2-digit' })
    : date.toLocaleDateString([], { month: 'short', day: 'numeric' })
}
</script>

<template>
  <Teleport to="body">
    <dialog
      ref="dialog"
      class="chat-switcher"
      :aria-labelledby="titleId"
      @cancel.prevent="emit('close')"
      @click="event => { if (event.target === dialog) emit('close') }"
    >
      <div class="switcher-content flex min-h-0 flex-col p-5 phone:p-4" v-on="swipe">
        <header class="mb-4 flex shrink-0 items-center justify-between gap-3">
          <h2 :id="titleId" class="flex items-center gap-2">
            <span class="cairn-app-tile size-8 shrink-0 rounded-[10px]" aria-hidden="true" />Conversations <span class="text-xs font-normal text-muted">{{ chats.length }}</span>
          </h2>
          <button :class="iconButton" aria-label="Close conversations" @click="emit('close')">
            <Icon :name="X" :size="19" />
          </button>
        </header>
        <button class="mb-4 flex min-h-11 shrink-0 items-center justify-center gap-2 rounded-2xl bg-accent px-3 py-2 text-sm font-semibold text-canvas" @click="emit('create', $event)">
          <Icon :name="Plus" :size="17" />New conversation
        </button>
        <label class="relative mb-4 block shrink-0">
          <Icon :name="Search" :size="16" class="pointer-events-none absolute left-3 top-1/2 -translate-y-1/2 text-muted" />
          <input
            v-model="query"
            type="search"
            autofocus
            aria-label="Search conversations"
            placeholder="Search conversations…"
            class="pl-10! text-sm! phone:text-base!"
          >
        </label>
        <nav aria-label="Recent conversations" class="min-h-0 flex-1 overflow-auto overscroll-contain px-1 [scrollbar-width:thin]">
          <p v-if="!chats.length" class="px-2 py-6 text-center text-xs text-muted">
            Your conversations will appear here.
          </p>
          <p v-else-if="!groups.length" role="status" class="px-2 py-6 text-center text-xs text-muted">
            No conversations match your search.
          </p>
          <section v-for="group in groups" :key="group.title" class="mb-4">
            <h3 class="mb-2 px-2 text-[11px]! font-normal text-muted">
              {{ group.title }}
            </h3>
            <div v-for="chat in group.chats" :key="chat.id" class="flex items-start gap-1">
              <RouterLink
                :to="chatPath(chat)"
                :aria-current="chat.id === selected ? 'page' : undefined"
                class="conversation-choice mb-1 min-w-0 flex flex-1 gap-3 rounded-2xl border border-transparent px-3 py-3 hover:bg-hover"
                :class="chat.id === selected ? 'border-accent/25! bg-accent/10' : ''"
                @click="emit('close')"
              >
                <div class="min-w-0 flex-1">
                  <span class="line-clamp-2 text-sm font-semibold leading-relaxed wrap-anywhere">{{ chat.title }}</span>
                  <span class="mt-1 block text-xs leading-relaxed text-muted wrap-anywhere">{{ chat.agentName }}<template v-if="chat.projectName"> · {{ chat.projectName }}</template></span>
                  <span v-if="chat.pendingQuestions" class="mt-2 inline-block rounded-md bg-warning-surface px-2 py-1 text-[10px] text-warning">{{ chat.pendingQuestions }} awaiting answer</span>
                  <span v-else-if="chat.status === 'running' || chat.status === 'queued'" class="mt-2 flex items-center gap-1.5 text-[10px]" :class="chat.paused || isExclusivelySuspended(chat) ? 'text-muted' : 'text-accent'"><Icon :name="Clock" :size="12" />{{ chat.paused ? 'Paused' : isExclusivelySuspended(chat) ? exclusiveSuspensionLabel : chat.status === 'queued' ? 'Queued' : 'Working' }}</span>
                  <span v-else-if="chat.wakeup && chat.status === 'succeeded' && !chat.paused" class="mt-2 flex items-center gap-1.5 text-[10px] text-accent"><Icon :name="continuesGoal(chat.wakeup) ? Target : Hourglass" :size="12" />{{ continuesGoal(chat.wakeup) ? 'Continuing toward the goal' : waitTarget(chat.wakeup).short }}</span>
                  <span v-else-if="chat.status === 'failed' || chat.status === 'interrupted'" class="mt-2 block text-[10px] text-danger">{{ chat.status === 'failed' ? 'Response failed' : 'Interrupted' }}</span>
                </div>
                <time :datetime="new Date(chat.updatedAt).toISOString()" class="shrink-0 pt-1 text-[10px] text-muted phone:hidden">{{ time(chat.updatedAt) }}</time>
              </RouterLink>
              <button
                v-if="canUseAgent(state.usableAgents, chat.agentId)"
                :aria-label="`Delete ${chat.title}`"
                class="mt-2 flex size-11 shrink-0 items-center justify-center rounded-full text-[11px] text-muted hover:bg-danger-surface hover:text-danger focus-visible:outline-2 focus-visible:outline-accent"
                @click="confirmation = chat"
              >
                <Icon :name="Trash2" :size="16" />
              </button>
            </div>
          </section>
        </nav>
        <nav class="mt-auto flex shrink-0 items-center justify-around border-t border-line pt-3 text-sm font-medium text-muted" aria-label="Workspace">
          <slot />
        </nav>
      </div>
    </dialog>
    <ConversationDeletion
      v-if="confirmation"
      :chat="confirmation"
      @close="confirmation = undefined"
      @deleted="id => { confirmation = undefined; emit('deleted', id) }"
    />
  </Teleport>
</template>

<style scoped>
.chat-switcher {
  position: fixed;
  inset: var(--visible-top, 0px) auto auto 0;
  margin: 0;
  padding: env(safe-area-inset-top) 0 env(safe-area-inset-bottom) env(safe-area-inset-left);
  width: min(390px, 86vw);
  max-width: none;
  height: var(--visible-height, 100dvh);
  max-height: none;
  border: none;
  border-radius: 0 28px 28px 0;
  background: var(--color-raised);
  color: var(--color-ink);
  overflow: hidden;
}
.switcher-content { height: 100%; }
.switcher-content :slotted(a) { padding: 10px 6px; display: grid; justify-items: center; gap: 5px; }
.chat-switcher::backdrop { background: #07091485; }
@media (prefers-reduced-motion: no-preference) {
  .chat-switcher[open] { animation: navigation-in .29s var(--ease-signal); }
  @keyframes navigation-in { from { transform: translateX(-100%); } }
}
/* Short windows need the search field and results in the same scroll area. */
.short-drawer .switcher-content {
  overflow-y: auto;
  overscroll-behavior: contain;
}
.short-drawer .switcher-content nav {
  flex: none;
  overflow: visible;
}
</style>
