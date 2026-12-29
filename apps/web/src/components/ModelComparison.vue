<script setup lang="ts">
import type { ComparisonResult } from '../../../../packages/contracts/generated/typescript/ComparisonResult'
import type { ModelComparison } from '../../../../packages/contracts/generated/typescript/ModelComparison'
import {
  computed,
  nextTick,
  onBeforeUnmount,
  onMounted,
  ref,
  shallowRef,
} from 'vue'
import { useRouter } from 'vue-router'
import { getModelComparison } from '../../../../packages/contracts/generated/getModelComparison'
import { updateModelComparison } from '../../../../packages/contracts/generated/updateModelComparison'
import { analytics } from '../analytics'
import { api, ApiError, apiOnce } from '../api'
import { ArrowUpRight, GitBranch, RefreshCw } from '../icons'
import {
  choiceLabel,
  comparisonRetryReceipt,
  comparisonStates,
  fileChanges,
  inProgress,
  comparisonPositions as positions,
} from '../model-comparison'
import { duration } from '../time'
import { chatPath } from '../workspace-links'
import Icon from './Icon.vue'
import UiAlert from './UiAlert.vue'
import UiButton from './UiButton.vue'

const props = defineProps<{ chatId: string, scope: string, readOnly: boolean }>()

const router = useRouter()
const scroll = ref<HTMLElement>()
const comparison = shallowRef<ModelComparison>()
const expanded = ref(false)
const longTask = computed(() => comparison.value && (comparison.value.task.length > 100 || comparison.value.task.includes('\n')))
const refreshing = ref(false)
const updating = ref(false)
const updateError = ref('')
const error = ref('')
const changes = computed(() => comparison.value && fileChanges(comparison.value.candidates))
const busy = computed(() => updating.value || !!error.value || (refreshing.value && !!updateError.value))
const active = computed(() => comparison.value?.candidates.some(inProgress))
const labels = ['A', 'B']
let timer: ReturnType<typeof setTimeout> | undefined
let generation = 0

function clearClosedRetries(result: ModelComparison, stopBoth = false) {
  for (const item of result.candidates) {
    if (stopBoth || result.stopped || result.selectedId || item.state === 'stopped')
      comparisonRetryReceipt(props.scope, item.chatId).clear()
  }
}

function schedule() {
  clearTimeout(timer)
  if (!document.hidden)
    timer = setTimeout(refresh, active.value || error.value ? 4000 : 30000)
}

async function refresh() {
  if (updating.value || refreshing.value || document.hidden)
    return
  const current = ++generation
  refreshing.value = true
  try {
    const result = await getModelComparison(apiOnce, { chatId: props.chatId })
    if (current !== generation)
      return
    const initial = !comparison.value
    clearClosedRetries(result)
    comparison.value = result
    error.value = ''
    if (initial) {
      await nextTick()
      if (scroll.value)
        scroll.value.scrollTop = positions.get(props.chatId) ?? 0
    }
  }
  catch (e) {
    if (current === generation) {
      if (e instanceof ApiError && [401, 403, 404].includes(e.status))
        comparison.value = undefined
      error.value = (e as Error).message || 'Could not refresh results.'
    }
  }
  finally {
    if (current === generation) {
      refreshing.value = false
      schedule()
    }
  }
}

async function update(action: 'choose' | 'retry' | 'stop', candidateId?: string) {
  if (busy.value || (props.readOnly && action !== 'stop'))
    return
  clearTimeout(timer)
  const current = ++generation
  refreshing.value = false
  updating.value = true
  updateError.value = ''
  try {
    // A retry can finish and fail again before a lost acknowledgement is recovered.
    const receipt = candidateId ? comparisonRetryReceipt(props.scope, candidateId) : undefined
    const requestId = action === 'retry' ? receipt?.begin() : undefined
    const result = await updateModelComparison(api, {
      chatId: props.chatId,
      action,
      candidateId,
      requestId,
    })
    receipt?.clear(requestId)
    clearClosedRetries(result, action === 'stop' && !candidateId)
    if (current !== generation)
      return
    comparison.value = result

    if (action === 'choose' && candidateId && result.selectedId === candidateId) {
      analytics.track('model_comparison_chosen')
      await router.push(chatPath({ id: candidateId }))
    }
  }
  catch (e) {
    if (current === generation) {
      updateError.value = (e as Error).message || 'The comparison could not be updated.'
      if (e instanceof ApiError && [401, 403, 404].includes(e.status))
        comparison.value = undefined
    }
  }
  finally {
    if (current === generation) {
      updating.value = false
      if (updateError.value)
        void refresh()
      else
        schedule()
    }
  }
}

onMounted(() => {
  document.addEventListener('visibilitychange', refresh)
  void refresh()
})
onBeforeUnmount(() => {
  generation++
  document.removeEventListener('visibilitychange', refresh)
  clearTimeout(timer)
  if (comparison.value && scroll.value) {
    if (positions.size >= 32)
      positions.delete(positions.keys().next().value!)
    positions.set(props.chatId, scroll.value.scrollTop)
  }
})

function differentModel(item: ComparisonResult) {
  return (item.observedProvider && item.observedProvider !== item.requested.provider)
    || (item.observedSelection && item.observedSelection !== item.requested.model)
}
</script>

<template>
  <section ref="scroll" aria-label="Model comparison" class="min-h-0 flex-1 overflow-y-auto overscroll-contain [scrollbar-gutter:stable]">
    <div class="mx-auto grid max-w-220 grid-cols-1 gap-5 p-4 pb-16 wrap-anywhere phone:px-1">
      <header class="flex flex-wrap items-center justify-between gap-3">
        <h2 class="text-xl font-semibold">
          Model comparison
        </h2>
        <div class="flex gap-2">
          <UiButton size="small" :disabled="refreshing || updating" @click="refresh">
            <Icon :name="RefreshCw" :size="14" />Refresh
          </UiButton>
          <UiButton
            v-if="active && !comparison?.stopped && !comparison?.selectedId"
            size="small"
            :disabled="busy"
            @click="update('stop')"
          >
            Stop both
          </UiButton>
        </div>
      </header>
      <UiAlert v-if="error || updateError">
        {{ error || updateError }}
      </UiAlert>
      <p v-if="!comparison && !error" role="status" class="text-sm text-muted">
        Loading results…
      </p>
      <template v-if="comparison">
        <div>
          <p class="mb-2 text-sm whitespace-pre-wrap" :class="{ 'line-clamp-3': longTask && !expanded }">
            {{ comparison.task }}
          </p>
          <button
            v-if="longTask"
            class="mb-2 text-xs font-medium text-accent"
            :aria-expanded="expanded"
            @click="expanded = !expanded"
          >
            {{ expanded ? 'Collapse task' : 'Show full task' }}
          </button>
          <p class="text-xs text-muted">
            <Icon :name="GitBranch" :size="14" /> {{ comparison.branch }} · <code>{{ comparison.revision }}</code>
            · {{ comparison.maxConcurrentTasks === 1 ? 'One task at a time' : 'Up to two tasks at a time' }}
          </p>
        </div>
        <p v-if="comparison.stopped" role="status" class="text-sm font-semibold">
          Comparison stopped
        </p>
        <p v-if="readOnly" role="status" class="text-sm text-muted">
          You need access to the agent, delegation and project to retry or choose a candidate.
        </p>
        <p v-else-if="comparison.candidates.some(item => item.canChoose)" class="text-sm text-muted">
          Choose once to continue in that conversation and workspace. The other candidate stays separate.
        </p>
        <div class="grid min-w-0 grid-cols-2 gap-3 phone:gap-1.5">
          <section
            v-for="(item, index) in comparison.candidates"
            :key="item.chatId"
            :aria-label="`Candidate ${labels[index]}`"
            class="row-span-9 grid min-w-0 grid-cols-1 grid-rows-subgrid gap-2 rounded-xl border bg-surface p-4 text-sm phone:p-2.5 phone:text-xs"
            :class="comparison.selectedId === item.chatId ? 'border-accent' : 'border-line'"
          >
            <div class="flex flex-wrap items-center justify-between gap-1">
              <h3 class="font-semibold">
                Candidate {{ labels[index] }}
              </h3>
              <span v-if="comparison.selectedId === item.chatId" class="font-semibold text-accent">Chosen</span>
            </div>
            <div class="font-medium" role="status">
              {{ comparisonStates[item.state] || item.state }}
              <span v-if="item.queuePaused && !['paused', 'stopped'].includes(item.state)"> · Queue paused</span>
              <p v-if="item.error" class="text-danger">
                {{ item.error }}
              </p>
            </div>
            <dl class="row-span-6 grid grid-rows-subgrid">
              <div>
                <dt class="text-xs text-muted">
                  Requested
                </dt>
                <dd>{{ choiceLabel(item.requested) }}</dd>
              </div>
              <div>
                <dt class="text-xs text-muted">
                  Observed
                </dt>
                <dd>
                  {{ [item.observedProvider, item.observedModel].filter(Boolean).join(' · ') || 'Unknown' }}
                  <span v-if="item.observedSelection && item.observedSelection !== item.observedModel" class="block">Selection · {{ item.observedSelection }}</span>
                  <span v-if="item.observedProvider === 'codex'" class="block">
                    Speed · {{ item.observedSpeed || 'Unknown' }}
                    <strong v-if="item.observedSpeed === 'standard' && item.requested.speed && item.requested.speed !== 'standard'" class="text-warning">Fallback to Standard</strong>
                    <span v-else-if="item.observedSpeed && item.observedSpeed !== 'standard' && item.observedSpeed !== 'unconfirmed'">(listed, application depends on account)</span>
                  </span>
                  <strong v-if="differentModel(item)" class="block text-warning">Different from request</strong>
                </dd>
              </div>
              <div>
                <dt class="text-xs text-muted">
                  Duration · Codex thread tokens
                </dt>
                <dd>{{ item.durationMs == null ? 'Unknown' : duration(item.durationMs) }} · {{ item.tokens?.toLocaleString() ?? 'Unknown' }}</dd>
              </div>
              <div>
                <dt class="text-xs text-muted">
                  Intervention
                </dt>
                <dd>{{ item.humanInput ? 'Human input' : item.intervened ? 'Additional input or model change' : 'None recorded' }}</dd>
              </div>
              <div>
                <dt class="text-xs text-muted">
                  Reported changes
                </dt>
                <dd v-if="item.added != null && item.removed != null">
                  {{ item.files.length }} {{ item.files.length === 1 ? 'file' : 'files' }} · +{{ item.added }} / −{{ item.removed }}
                </dd>
                <dd v-else>
                  Unknown
                </dd>
              </div>
              <div>
                <dt class="text-xs text-muted">
                  Test setup
                </dt>
                <dd :class="{ 'font-semibold text-warning': item.changedTests }">
                  {{ item.changedTests == null ? 'Unknown' : item.changedTests ? 'Changes reported' : 'Unchanged' }}
                </dd>
              </div>
            </dl>
            <div class="mt-auto grid justify-items-start gap-2">
              <RouterLink v-if="item.state !== 'deleted'" :to="chatPath({ id: item.chatId })" class="font-semibold text-accent hover:underline">
                Open conversation <Icon :name="ArrowUpRight" :size="14" />
              </RouterLink>
              <template v-if="!readOnly">
                <UiButton
                  v-if="item.canChoose"
                  variant="primary"
                  size="small"
                  class="max-w-full whitespace-normal"
                  :disabled="busy"
                  @click="update('choose', item.chatId)"
                >
                  Continue with {{ labels[index] }}
                </UiButton>
                <UiButton
                  v-if="item.canRetry"
                  size="small"
                  :disabled="busy"
                  @click="update('retry', item.chatId)"
                >
                  {{ comparisonRetryReceipt(scope, item.chatId).pending() ? 'Confirm retry for' : 'Retry' }} {{ labels[index] }}
                </UiButton>
              </template>
              <UiButton
                v-if="inProgress(item) && !comparison.stopped && item.chatId !== comparison.selectedId"
                size="small"
                :disabled="busy"
                @click="update('stop', item.chatId)"
              >
                Stop {{ labels[index] }}
              </UiButton>
            </div>
          </section>
        </div>
        <div>
          <h3 class="font-semibold">
            Common tests
          </h3>
          <p class="mt-1 mb-3 text-xs text-muted">
            Candidates report tests and file changes. Inspect their conversations to verify the results. Monetary cost is unknown.
          </p>
          <table class="w-full table-fixed text-left whitespace-normal text-sm phone:text-xs [&_th]:p-2 [&_td]:p-2">
            <thead>
              <tr class="text-muted">
                <th scope="col" class="w-1/2 py-2">
                  Command
                </th>
                <th scope="col">
                  A
                </th>
                <th scope="col">
                  B
                </th>
              </tr>
            </thead>
            <tbody>
              <tr v-for="(command, index) in comparison.tests" :key="index" class="border-t border-line">
                <th scope="row" class="py-2 pr-2 font-mono font-normal whitespace-pre-wrap">
                  {{ command }}
                </th>
                <td v-for="item in comparison.candidates" :key="item.chatId" :class="{ 'font-semibold text-danger': item.tests[index] === 'failed' }">
                  {{ item.tests[index] || 'Unknown' }}
                </td>
              </tr>
            </tbody>
          </table>
        </div>
        <div v-if="changes?.some(group => group.files.length)">
          <h3 class="mb-2 font-semibold">
            Reported files
          </h3>
          <dl v-for="group in changes" :key="group.label" class="grid grid-cols-[5em_minmax(0,1fr)] items-start border-t border-line py-2 text-sm">
            <dt>{{ group.label }}</dt>
            <dd class="grid gap-1">
              <span v-if="!group.files.length" class="text-muted">None</span>
              <code v-for="file in group.files" :key="file" class="whitespace-pre-wrap">{{ file }}</code>
            </dd>
          </dl>
        </div>
        <template v-for="(item, index) in comparison.candidates" :key="item.chatId">
          <div v-if="item.report || !changes && item.files.length">
            <h3 class="mb-2 font-semibold">
              Report {{ labels[index] }}
            </h3>
            <p v-if="item.report" class="text-sm whitespace-pre-wrap">
              {{ item.report }}
            </p>
            <code v-if="!changes && item.files.length" class="mt-2 block text-sm whitespace-pre-wrap">{{ item.files.join('\n') }}</code>
          </div>
        </template>
      </template>
    </div>
  </section>
</template>
