<script setup lang="ts">
import type { Chat } from '../../../../packages/contracts/chats'
import type { DiskWait } from '../../../../packages/contracts/generated/typescript/DiskWait'
import { onBeforeUnmount, ref, useId } from 'vue'
import { analytics } from '../analytics'
import {
  ChevronDown,
  CornerDownRight,
  FolderGit2,
  PanelLeft,
  Server,
  X,
} from '../icons'
import { chatPath } from '../workspace-links'
import Icon from './Icon.vue'

defineProps<{
  title: string
  project?: string | null
  requester?: Chat['requester']
  description?: string
  diskWait?: DiskWait
  diskLabel?: string
}>()
const emit = defineEmits<{ switch: [] }>()
const id = useId()
const diskId = useId()
const heading = ref<HTMLElement>()
const diskPreview = ref<HTMLElement>()
const preview = ref<HTMLElement>()
const button = ref<HTMLButtonElement>()

function position(event: ToggleEvent) {
  const panel = event.currentTarget
  if (event.newState !== 'open' || !heading.value || !(panel instanceof HTMLElement))
    return

  window.addEventListener('resize', dismiss, { once: true })
  const disk = panel === diskPreview.value
  const rect = heading.value.getBoundingClientRect()
  panel.style.top = `${rect.bottom + (disk ? 7 : 10)}px`
  panel.style.setProperty('--title-center', `${rect.left + rect.width / 2}px`)
  analytics.track(disk ? 'conversation_disk_wait_opened' : 'conversation_title_opened')
}

function dismiss() {
  preview.value?.hidePopover()
  diskPreview.value?.hidePopover()
}

function leave(event: FocusEvent) {
  const target = event.relatedTarget
  if (target instanceof Element && !preview.value?.contains(target) && target !== button.value)
    dismiss()
}

onBeforeUnmount(() => window.removeEventListener('resize', dismiss))
defineExpose({ button, dismiss })
</script>

<template>
  <h1 ref="heading" class="min-w-0 justify-self-center" :class="{ 'chat-float': diskWait }">
    <button
      ref="button"
      :popovertarget="id"
      :aria-label="title"
      :aria-description="description"
      class="flex max-w-full items-center gap-2 px-4 text-left text-[15px] leading-snug font-semibold tracking-tight phone:text-sm"
      :class="diskWait ? 'mx-auto min-h-6 rounded-t-2xl pt-1.5 leading-4' : 'chat-float min-h-11 py-1.5'"
    >
      <span v-if="requester" class="grid size-6 shrink-0 place-items-center rounded-lg bg-answer-surface text-answer" aria-hidden="true">
        <Icon :name="CornerDownRight" :size="16" />
      </span>
      <span v-else-if="project" aria-hidden="true" class="flex max-w-40 shrink-0 items-center gap-1.5 text-xs font-medium text-muted">
        <Icon :name="FolderGit2" :size="16" /><span class="truncate border-r border-line pr-3 tablet:hidden">{{ project }}</span>
      </span>
      <span class="min-w-0 truncate" :class="{ 'phone:line-clamp-2 phone:wrap-anywhere phone:whitespace-normal': !diskWait }">{{ title }}</span>
    </button>
    <button
      v-if="diskWait"
      :popovertarget="diskId"
      aria-haspopup="dialog"
      class="flex min-h-6 w-full items-center justify-center gap-1 rounded-b-2xl px-4 pb-1 text-xs font-medium tracking-normal text-warning"
    >
      <span class="truncate">{{ diskLabel }}</span>
      <Icon :name="ChevronDown" :size="14" class="disk-chevron shrink-0" />
    </button>
  </h1>
  <div
    v-if="diskWait"
    :id="diskId"
    ref="diskPreview"
    popover="auto"
    role="dialog"
    aria-label="Disk space"
    class="title-preview disk-preview rounded-[18px] border border-line bg-raised py-2.5 pr-4 pl-3 text-ink shadow-pop"
    @beforetoggle="position"
  >
    <div class="flex items-center gap-2.5 text-sm">
      <span class="grid size-8 shrink-0 place-items-center rounded-[10px] bg-warning-surface text-warning" aria-hidden="true">
        <Icon :name="Server" :size="18" />
      </span>
      <span v-if="diskWait.nodeName" class="min-w-0 flex-1 font-semibold wrap-anywhere">{{ diskWait.nodeName }}</span>
      <span class="max-w-34 text-right text-[13px] font-medium text-muted">
        {{ diskWait.shortfallGb ? `${diskWait.shortfallGb} GB more needed` : diskWait.checking ? 'Calculating…' : 'Not enough space' }}
      </span>
    </div>
  </div>
  <div
    :id="id"
    ref="preview"
    popover="auto"
    role="dialog"
    aria-label="Conversation title"
    class="title-preview rounded-[22px] border border-line bg-raised p-4 text-ink shadow-pop"
    @beforetoggle="position"
    @focusout="leave"
  >
    <div class="flex items-center justify-between text-xs font-semibold" :class="requester ? 'text-answer' : 'text-muted'">
      {{ requester ? 'Delegated task' : 'Conversation' }}
      <button
        class="grid size-9 place-items-center rounded-full hover:bg-hover"
        aria-label="Close title"
        :popovertarget="id"
        popovertargetaction="hide"
      >
        <Icon :name="X" :size="18" />
      </button>
    </div>
    <p class="mt-1! mb-3! text-lg font-semibold wrap-anywhere">
      {{ title }}
    </p>
    <RouterLink
      v-if="requester"
      :to="chatPath({ id: requester.chatId })"
      class="mb-2 flex items-center gap-3 rounded-xl bg-inset p-3 text-sm wrap-anywhere hover:bg-hover"
      data-testid="chat-requester"
    >
      <Icon :name="CornerDownRight" class="shrink-0 text-answer" :size="17" />
      <span><span class="block text-xs text-answer">Delegated by</span>{{ requester.title || 'New conversation' }}</span>
    </RouterLink>
    <div v-if="project" class="flex items-center gap-3 rounded-xl bg-inset p-3 text-sm wrap-anywhere">
      <Icon :name="FolderGit2" class="shrink-0 text-accent" :size="17" />
      <span><span class="block text-xs text-muted">Project</span>{{ project }}</span>
    </div>
    <button class="mt-2 hidden min-h-11 w-full items-center gap-3 rounded-xl px-3 text-sm hover:bg-hover phone:flex" @click="preview?.hidePopover(); emit('switch')">
      <Icon :name="PanelLeft" :size="17" />Conversations
    </button>
  </div>
</template>

<style scoped>
h1 { width: fit-content; max-width: min(100%, 36rem); margin: 0; }
.title-preview {
  position: fixed;
  inset: auto;
  margin: 0;
  --preview-width: min(410px, 100vw - 28px);
  --gutter: calc(var(--preview-width) / 2 + 14px);
  width: var(--preview-width);
  left: clamp(var(--gutter), var(--title-center), 100vw - var(--gutter));
  max-height: calc(100dvh - 106px - env(safe-area-inset-top));
  transform: translateX(-50%);
  overscroll-behavior: contain;
}
.disk-preview { --preview-width: min(248px, 100vw - 28px); }
h1:has(+ .disk-preview:popover-open) .disk-chevron { transform: rotate(180deg); }
@media (prefers-reduced-motion: no-preference) {
  .disk-chevron { transition: transform .18s ease; }
  .title-preview:popover-open { animation: title-arrive .18s ease-out; }
  @keyframes title-arrive { from { opacity: 0; translate: 0 -6px; } }
}
</style>
