<script setup lang="ts">
import type { HookRuleCatalog } from '../../../../packages/contracts/generated/typescript/HookRuleCatalog'
import type { HookRuleDefinition } from '../../../../packages/contracts/generated/typescript/HookRuleDefinition'
import type { TryHookRuleOutput } from '../../../../packages/contracts/generated/typescript/TryHookRuleOutput'
import {
  computed,
  onBeforeUnmount,
  ref,
  shallowRef,
  watch,
} from 'vue'
import { tryHookRule } from '../../../../packages/contracts/generated/tryHookRule'
import { analytics } from '../analytics'
import { api, ApiError } from '../api'
import { ChevronDown } from '../icons'
import {
  eventWords,
  trialAction,
  trialOutcome,
  trialRest,
} from '../rule-trial'
import { scheduleTimeFormatter } from '../schedule-time'
import { relativeTime } from '../time'
import Icon from './Icon.vue'
import UiAlert from './UiAlert.vue'
import UiButton from './UiButton.vue'
import UiHelp from './UiHelp.vue'

// What a rule would do with the latest events, before it is enabled. None of its actions is run.
const props = defineProps<{
  /** The checked definition; none while it has a problem. */
  definition?: HookRuleDefinition
  ruleId?: string
  catalog: HookRuleCatalog | null
  agentName: (id: string) => string
  heading: 'h2' | 'h3'
}>()

const output = shallowRef<TryHookRuleOutput>()
const error = ref('')
const trying = ref(false)
// Another answer starts folded, whatever was open in the last one.
const attempt = ref(0)
let generation = 0
// Aborted with its question, so that it gives its place on the installation back.
let request: AbortController | undefined

const clock = computed(() => props.definition?.trigger.type === 'clock' ? props.definition.trigger : undefined)
const names = computed(() => ({ agent: props.agentName, catalog: props.catalog }))

function forget() {
  generation++
  request?.abort()
  output.value = undefined
  error.value = ''
  trying.value = false
}

// What the previous version would do says nothing of this one.
watch(() => JSON.stringify(props.definition ?? null), forget)
onBeforeUnmount(forget)

async function run() {
  if (!props.definition || trying.value)
    return

  const asked = ++generation
  trying.value = true
  error.value = ''
  const { signal } = request = new AbortController()
  try {
    const tried = await tryHookRule((path, options) => api(path, { ...options, signal }), { ruleId: props.ruleId, definition: props.definition })
    if (asked !== generation)
      return

    output.value = tried
    attempt.value++
    analytics.track('rule_tried', {
      is_schedule: props.definition.trigger.type === 'clock',
      event_count: tried.trials.length,
      acting_count: tried.trials.filter(trial => trial.outcome === 'acts').length,
    })
  }
  catch (cause) {
    if (asked === generation) {
      output.value = undefined
      error.value = cause instanceof ApiError && cause.status === 404 && cause.message !== 'Rule not found'
        ? 'Update this installation to try rules.'
        : (cause as Error).message
    }
  }
  finally {
    if (asked === generation)
      trying.value = false
  }
}

const when = (at: number) => clock.value ? scheduleTimeFormatter(clock.value.timezone)(at) : relativeTime(at)
const nothing = computed(() => props.definition?.trigger.type === 'cairn'
  ? 'No such event was kept. Cairn keeps this kind only when a rule of the same creator did something with it.'
  : clock.value ? 'This schedule has no date left.' : 'No such event was kept. Cairn keeps the latest 20 of each connected service, for seven days: send one, then try again.')
const withheld = computed(() => {
  const count = output.value?.withheld ?? 0
  const agent = props.definition ? props.agentName(props.definition.executionAgentId) : ''
  const why = props.definition?.trigger.type === 'cairn'
    ? `${count === 1 ? 'its conversation is' : 'their conversations are'} gone, or with an agent the rule’s creator may no longer use.`
    : `${agent} may not receive ${count === 1 ? 'it' : 'them'}, or it could not be checked.`
  return count ? `${count} ${output.value?.trials.length ? 'more ' : ''}${count === 1 ? 'event is' : 'events are'} left out: ${why}` : ''
})
// There before the answer, so that it is read out.
const told = computed(() => {
  if (trying.value)
    return 'Trying…'

  const count = output.value?.trials.length
  return count === undefined ? '' : `${count} ${clock.value ? 'date' : 'event'}${count === 1 ? '' : 's'} tried`
})
const pretty = (value: unknown) => JSON.stringify(value, null, 2)
</script>

<template>
  <section aria-labelledby="rule-trial" class="grid min-w-0 grid-cols-1 content-start gap-3">
    <component :is="heading" id="rule-trial" class="text-lg! font-bold!">
      Try it
    </component>
    <div class="flex items-start gap-1">
      <p class="text-[13px] leading-relaxed text-muted">
        See what it would do with {{ clock ? 'its next dates' : 'recent events' }}. No action is run.
      </p>
      <UiHelp class="-my-0.5" about="Trying a rule" text="Each action is supposed to succeed. Conversations and remembered values are read as they are now. Hourly limits and refusals of a tool are not foreseen." />
    </div>
    <UiButton
      class="justify-self-start"
      :disabled="!definition"
      :aria-disabled="trying || undefined"
      @click="run"
    >
      {{ trying ? 'Trying…' : output ? 'Try again' : clock ? 'Try its next dates' : 'Try recent events' }}
    </UiButton>
    <UiAlert v-if="error" class="my-0">
      {{ error }}
    </UiAlert>
    <div role="status" class="sr-only">
      {{ told }}
    </div>
    <template v-if="output">
      <ul v-if="output.trials.length" aria-label="What it would do" class="grid grid-cols-1 gap-2">
        <li v-for="(trial, index) in output.trials" :key="`${attempt}-${index}`">
          <details class="group/trial min-w-0 rounded-2xl border border-line bg-surface">
            <summary class="flex min-h-11 cursor-pointer list-none items-start gap-2.5 rounded-2xl px-3.5 py-3 text-[13px] focus-visible:outline-2 focus-visible:-outline-offset-2 focus-visible:outline-accent [&::-webkit-details-marker]:hidden">
              <Icon
                :name="trialOutcome(trial, names).icon"
                :size="17"
                class="mt-px shrink-0"
                :class="trialOutcome(trial, names).tone"
              />
              <span class="min-w-0 flex-1">
                <span class="line-clamp-3 font-semibold wrap-anywhere text-ink">{{ trialOutcome(trial, names).text }}</span>
                <span class="mt-0.5 block truncate text-xs text-muted">{{ [when(trial.event.receivedAt), clock ? '' : eventWords(trial.event.payload)].filter(Boolean).join(' · ') }}</span>
              </span>
              <Icon :name="ChevronDown" :size="15" class="mt-0.5 shrink-0 text-subtle transition-transform group-open/trial:rotate-180 motion-reduce:transition-none" />
            </summary>
            <div class="grid grid-cols-1 gap-3 border-t border-line px-3.5 py-3 text-[13px]">
              <p v-if="trial.error" class="wrap-anywhere text-danger">
                {{ trial.error }}
              </p>
              <ol v-if="trial.actions.length" class="grid grid-cols-1 gap-2.5">
                <li v-for="(action, step) in trial.actions" :key="step" class="min-w-0">
                  <p v-if="trial.actions.length > 1 || trial.outcome === 'failed'" class="font-semibold wrap-anywhere">
                    {{ action.label && action.label !== action.kind ? action.label : trialAction(action, names).title }}
                  </p>
                  <p v-if="trialAction(action, names).detail" class="mt-0.5 max-h-60 overflow-y-auto wrap-anywhere whitespace-pre-wrap text-muted">
                    {{ trialAction(action, names).detail }}
                  </p>
                </li>
              </ol>
              <p v-if="trialRest(trial)" class="text-muted">
                {{ trialRest(trial) }}
              </p>
              <details>
                <summary class="cursor-pointer text-xs font-semibold text-muted phone:min-h-11">
                  {{ clock ? 'What it receives' : 'The event' }}
                </summary>
                <pre class="mt-2 max-h-80 overflow-auto rounded-xl bg-inset p-3 text-xs">{{ pretty(trial.event.payload) }}</pre>
              </details>
            </div>
          </details>
        </li>
      </ul>
      <p v-else-if="!withheld && !output.truncated" class="rounded-2xl border border-dashed border-control px-3.5 py-3 text-[13px] text-muted">
        {{ nothing }}
      </p>
      <p v-if="withheld" class="text-xs text-muted">
        {{ withheld }}
      </p>
      <p v-if="output.truncated" class="text-xs text-muted">
        Some {{ clock ? 'dates' : 'events' }} were left out: trying them all takes too long, or gives too much to show.
      </p>
    </template>
  </section>
</template>
