<script setup lang="ts">
import type { ChatDetail } from '../../../../packages/contracts/chats'
import type { ChatGoalAction } from '../../../../packages/contracts/generated/typescript/ChatGoalAction'
import { computed, ref, useId } from 'vue'
import { goalView } from '../goal'
import {
  ChevronUp,
  Pause,
  Play,
  Target,
  X,
} from '../icons'
import Icon from './Icon.vue'

// The conversation's goal beside the composer: what Cairn keeps working toward, and how to hold it.
const props = defineProps<{ chat: ChatDetail, busy?: boolean, canResume: boolean }>()
defineEmits<{ update: [action: ChatGoalAction] }>()

const open = ref(false)
const detailId = useId()
const goal = computed(() => props.chat.goal!)
const view = computed(() => goalView(props.chat)!)
const tone = computed(() => ({
  accent: 'text-accent',
  muted: 'text-muted',
  warning: 'text-warning',
  success: 'text-success',
})[view.value.tone])
const turns = computed(() => `${goal.value.turns} of ${goal.value.maxTurns} automatic turns`)
</script>

<template>
  <section class="mb-2 rounded-card border border-line bg-surface" aria-label="Goal" data-testid="goal-bar">
    <div class="flex min-h-11 items-center gap-1 pr-1">
      <button
        type="button"
        class="flex min-h-11 min-w-0 flex-1 items-center gap-2.5 rounded-card px-2.5 py-1.5 text-left hover:bg-hover/60"
        :aria-expanded="open"
        :aria-controls="detailId"
        @click="open = !open"
      >
        <Icon
          :name="Target"
          :size="16"
          class="shrink-0"
          :class="tone"
        />
        <span class="shrink-0 font-heading text-xs font-semibold" :class="tone" role="status">{{ view.label }}</span>
        <span class="min-w-0 flex-1 truncate text-xs text-ink">{{ goal.objective }}</span>
        <Icon
          :name="ChevronUp"
          :size="16"
          class="shrink-0 text-muted transition-transform"
          :class="open ? '' : 'rotate-180'"
        />
      </button>
      <button
        v-if="view.action === 'pause' || (view.action === 'resume' && canResume)"
        type="button"
        class="grid size-11 shrink-0 place-items-center rounded-full text-muted hover:bg-hover"
        :aria-label="view.action === 'pause' ? 'Pause the goal' : 'Resume the goal'"
        :title="view.action === 'pause' ? 'Pause the goal: the current turn finishes, and no other starts' : 'Resume the goal'"
        :disabled="busy"
        @click="$emit('update', view.action)"
      >
        <Icon :name="view.action === 'pause' ? Pause : Play" :size="16" />
      </button>
      <button
        type="button"
        class="grid size-11 shrink-0 place-items-center rounded-full text-muted hover:bg-hover"
        aria-label="Clear the goal"
        title="Clear the goal"
        :disabled="busy"
        @click="$emit('update', 'clear')"
      >
        <Icon :name="X" :size="16" />
      </button>
    </div>
    <div v-show="open" :id="detailId" class="max-h-60 overflow-auto border-t border-line px-3 py-2.5 text-xs">
      <p class="m-0! whitespace-pre-wrap text-ink wrap-anywhere">
        {{ goal.objective }}
      </p>
      <p v-if="goal.note" class="mt-2! mb-0! whitespace-pre-wrap text-muted wrap-anywhere">
        {{ goal.note }}
      </p>
      <p class="mt-2! mb-0! text-2xs text-muted">
        {{ turns }}
      </p>
    </div>
  </section>
</template>
