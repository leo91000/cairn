<script setup lang="ts">
import type { ConversationExecution } from '../../../../packages/contracts/contracts'
import {
  computed,
  inject,
  nextTick,
  ref,
} from 'vue'
import { isNavigationFailure, NavigationFailureType, useRouter } from 'vue-router'
import { state } from '../api'
import { ChevronRight } from '../icons'
import { connectionTone, installationKey, routeLabel } from '../installation-context'
import { focusSettingsDestinationKey } from '../settings-paths'
import Icon from './Icon.vue'
import Modal from './Modal.vue'
import NodeExecution from './NodeExecution.vue'
import VirtualSelect from './VirtualSelect.vue'

// Phones keep the installation, its route and the runner here instead of in permanent bars.
const props = defineProps<{
  run?: ConversationExecution | null
  agent?: string
  project?: string | null
  returnFocus?: HTMLElement | (() => HTMLElement | undefined)
}>()
const emit = defineEmits<{ close: [handingOffFocus?: boolean] }>()
const router = useRouter()
const focusDestination = inject(focusSettingsDestinationKey)
const installation = inject(installationKey, null)
const current = computed(() => installation?.current.value ?? null)
const owner = computed(() => (current.value?.role ?? state.installationRole) === 'owner')
// NodeExecution loads the placement itself and stays empty while only the master runner exists.
const runnerRelevant = ref(false)
let handingOffFocus = false

function returnFocus() {
  if (handingOffFocus)
    return false
  const opener = props.returnFocus
  return typeof opener === 'function' ? opener() : opener
}

function select(id: string) {
  if (id !== current.value?.id)
    installation?.select(id)
}

async function add(event: MouseEvent) {
  handingOffFocus = event.detail === 0
  try {
    emit('close', handingOffFocus)
    await nextTick()
    await installation?.add(event)
  }
  finally {
    handingOffFocus = false
  }
}

async function openSettings(event: MouseEvent) {
  const keyboard = event.detail === 0
  if (!keyboard)
    emit('close')

  handingOffFocus = keyboard
  try {
    const destination = '/settings/installation'
    // Keep the keyboard action focused while route guards decide whether to leave.
    const failure = await router.push(destination)
    const arrived = !failure || isNavigationFailure(failure, NavigationFailureType.duplicated)
    if (arrived && keyboard && router.currentRoute.value.path === destination) {
      emit('close', handingOffFocus)
      await nextTick()
      if (router.currentRoute.value.path === destination)
        focusDestination?.()
    }
  }
  finally {
    handingOffFocus = false
  }
}
</script>

<template>
  <Modal
    title="Connection"
    sheet
    :return-focus="returnFocus"
    @close="emit('close')"
  >
    <div class="px-5 pb-5">
      <dl class="connection-rows m-0 text-sm">
        <div>
          <dt>Installation</dt>
          <dd>
            <VirtualSelect
              v-if="current && current.options.length > 1"
              :model-value="current.id"
              label="Current installation"
              :options="current.options"
              :disabled="current.disabled"
              compact
              hide-label
              variant="ghost"
              action-label="Add an installation"
              class="max-w-60!"
              @update:model-value="select"
              @action="add"
            />
            <span v-else class="truncate font-semibold">{{ current?.name }}</span>
          </dd>
        </div>
        <div>
          <dt>Role</dt>
          <dd>{{ owner ? 'Owner' : 'Member' }}</dd>
        </div>
        <div>
          <dt>Route</dt>
          <dd class="flex items-center gap-2">
            <span aria-hidden="true" class="size-2 shrink-0 rounded-full" :class="connectionTone(current, state.transportRoute)" />
            <span v-if="current && current.status !== 'Online'" class="text-muted">{{ current.status }} ·</span>
            {{ routeLabel(state.transportRoute) }}
          </dd>
        </div>
        <!-- v-show, not v-if: the chip must stay mounted to learn whether there is a runner to show. -->
        <div v-if="run && owner" v-show="runnerRelevant">
          <dt>Runner</dt>
          <dd>
            <NodeExecution :key="run.chatId" :run="run" @relevance="runnerRelevant = $event" />
          </dd>
        </div>
        <div v-if="agent">
          <dt>Agent · project</dt>
          <dd class="truncate">
            {{ [agent, project].filter(Boolean).join(' · ') }}
          </dd>
        </div>
      </dl>
      <button
        v-if="owner"
        type="button"
        class="flex min-h-12 w-full items-center justify-between gap-3 text-left text-sm text-muted hover:text-ink"
        @click="openSettings"
      >
        Installation settings<Icon :name="ChevronRight" :size="18" />
      </button>
    </div>
  </Modal>
</template>

<style scoped>
.connection-rows > div {
  display: flex;
  min-height: 52px;
  align-items: center;
  justify-content: space-between;
  gap: 16px;
  border-bottom: 1px solid var(--color-line);
}
.connection-rows dt { flex-shrink: 0; color: var(--color-muted); }
.connection-rows dd { margin: 0; min-width: 0; display: flex; justify-content: flex-end; text-align: right; }
</style>
