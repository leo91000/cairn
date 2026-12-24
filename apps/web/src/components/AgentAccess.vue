<script setup lang="ts">
import type { ChipTone, SectionId } from '../agent-access'
import type { IconName } from '../icons'
import AccessChip from './AccessChip.vue'
import Icon from './Icon.vue'

// What the agent can reach, one card per kind of resource: how much, then what by name. Each card
// opens the list where it is chosen.
defineProps<{
  cards: {
    section: SectionId
    title: string
    icon: IconName
    summary: string
    names: { id: string, name: string, state?: { online: boolean, label: string } }[]
    more?: number
    detail?: string
    chip?: { tone: ChipTone, label: string }
    // The main agent's own access never changes.
    fixed?: boolean
    changed?: boolean
    error?: boolean
  }[]
}>()
const emit = defineEmits<{ open: [section: SectionId] }>()
</script>

<template>
  <ul class="grid min-w-0 grid-cols-2 gap-3 @max-[700px]:grid-cols-1">
    <li
      v-for="card in cards"
      :key="card.section"
      class="flex min-w-0 flex-col gap-3.5 rounded-[18px] border border-line bg-surface px-5 py-4.5 last:odd:col-span-full phone:px-4"
      :data-agent-card="card.section"
    >
      <div class="flex min-w-0 items-center gap-3">
        <span class="grid size-9 shrink-0 place-items-center rounded-[11px] bg-variant text-muted"><Icon :name="card.icon" :size="18" /></span>
        <div class="min-w-0 flex-1">
          <h2 class="flex items-center gap-2 text-[15px]! leading-snug! font-bold!">
            <span class="truncate">{{ card.title }}</span>
            <span
              v-if="card.error || card.changed"
              role="img"
              class="size-2 shrink-0 rounded-full"
              :class="card.error ? 'bg-danger' : 'bg-accent'"
              :aria-label="card.error ? 'Has an error' : 'Changed'"
            />
          </h2>
          <p class="truncate text-xs text-muted" :title="card.summary">
            {{ card.summary }}
          </p>
        </div>
        <AccessChip v-if="card.fixed" tone="fixed">
          Fixed
        </AccessChip>
        <button
          v-else
          type="button"
          :data-agent-open="card.section"
          class="press min-h-8.5 shrink-0 rounded-[10px] bg-variant px-3 text-[13px] font-semibold text-ink hover:bg-hover focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-accent phone:min-h-11"
          @click="emit('open', card.section)"
        >
          Change<span class="sr-only"> {{ card.title }}</span>
        </button>
      </div>
      <div v-if="card.names.length || card.detail || card.chip" class="flex min-w-0 flex-wrap items-center gap-1.5">
        <AccessChip v-if="card.chip" :tone="card.chip.tone">
          {{ card.chip.label }}
        </AccessChip>
        <span
          v-for="item in card.names"
          :key="item.id"
          class="inline-flex min-h-7.5 max-w-full items-center gap-1.5 rounded-[10px] border border-line px-2.5 text-xs font-medium text-ink"
        >
          <i
            v-if="item.state"
            aria-hidden="true"
            class="size-1.75 shrink-0 rounded-full"
            :class="item.state.online ? 'bg-success' : 'bg-control'"
          />
          <span class="truncate">{{ item.name }}</span>
          <span v-if="item.state && !item.state.online" class="shrink-0 font-normal text-muted">{{ item.state.label }}</span>
        </span>
        <span v-if="card.more" class="px-1 text-xs font-medium text-muted">+{{ card.more }}</span>
        <p v-if="card.detail" class="w-full text-xs leading-relaxed text-muted">
          {{ card.detail }}
        </p>
      </div>
    </li>
  </ul>
</template>
