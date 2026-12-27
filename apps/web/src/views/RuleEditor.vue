<script setup lang="ts">
import type { HookRule } from '../../../../packages/contracts/generated/typescript/HookRule'
import type { HookRuleCatalog } from '../../../../packages/contracts/generated/typescript/HookRuleCatalog'
import type { HookRuleDefinition } from '../../../../packages/contracts/generated/typescript/HookRuleDefinition'
import type { HookRuleProblem } from '../../../../packages/contracts/generated/typescript/HookRuleProblem'
import type { HookRuleWarning } from '../../../../packages/contracts/generated/typescript/HookRuleWarning'
import {
  computed,
  nextTick,
  onBeforeUnmount,
  onMounted,
  ref,
  shallowRef,
  watch,
} from 'vue'
import { useRoute, useRouter } from 'vue-router'
import { createHookRule } from '../../../../packages/contracts/generated/createHookRule'
import { getHookRule } from '../../../../packages/contracts/generated/getHookRule'
import { getHookRuleCatalog } from '../../../../packages/contracts/generated/getHookRuleCatalog'
import { replaceHookRule } from '../../../../packages/contracts/generated/replaceHookRule'
import { validateHookRule } from '../../../../packages/contracts/generated/validateHookRule'
import { analytics } from '../analytics'
import { api, ApiError, notify } from '../api'
import ClockPreview from '../components/ClockPreview.vue'
import ClockScheduleFields from '../components/ClockScheduleFields.vue'
import Icon from '../components/Icon.vue'
import Modal from '../components/Modal.vue'
import RuleCodeInput from '../components/RuleCodeInput.vue'
import RuleDescribe from '../components/RuleDescribe.vue'
import RuleTrial from '../components/RuleTrial.vue'
import SavedRuleCode from '../components/SavedRuleCode.vue'
import UiAlert from '../components/UiAlert.vue'
import UiButton from '../components/UiButton.vue'
import UiHelp from '../components/UiHelp.vue'
import { guardEditorNavigation, useDiscardNavigation } from '../discard-navigation'
import { highlight } from '../highlight-core'
import { cairnHookTitles, sameRuleDefinition, triggerKey } from '../hook-rules'
import {
  ArrowLeft,
  Check,
  CircleAlert,
  LoaderCircle,
} from '../icons'
import { focusAndReveal } from '../navigation-focus'
import { rulePreview } from '../page-previews'
import {
  generatedSourceNotice,
  handlerDraft,
  handlerFields,
  handlerRequest,
  handlerSignatures,
  optionDescription,
  optionLimits,
  readTrigger,
  ruleCode,
  signatures,
  starterCode,
  withOptions,
} from '../rule-code'

const route = useRoute()
const router = useRouter()
const id = computed(() => typeof route.params.id === 'string' ? route.params.id : null)
// Definitions contain arbitrary JSON, including keys Vue treats as ref metadata.
const catalog = shallowRef<HookRuleCatalog | null>(null)
const rule = shallowRef<HookRule | null>(null)
const targetRuleId = computed(() => rule.value?.id ?? id.value)
const definition = shallowRef<HookRuleDefinition | null>(null)
const problems = ref<HookRuleProblem[]>([])
const warnings = ref<HookRuleWarning[]>([])
const checking = ref(false)
const saving = ref(false)
const error = ref('')
const code = ref('')
const original = ref('')
const fields = ref<ReturnType<typeof handlerFields> | null>(null)
const referenceHelp = computed(() => fields.value
  ? [
      'JavaScript runs on each event. Use payload, event, values and now (Unix milliseconds). Await each call. Checking runs no actions.',
      'Add { "instanceId": "…", "tool": "…" } to handler.tools before calling a plugin. Set handler.startAgentId or handler.projectId to override the default launch.',
    ].join('\n\n')
  : 'JavaScript builds the rule when you check and save. Use cel(\'payload.field\') or template() for event data. Checking runs no actions.')
const draft = computed(() => JSON.stringify([fields.value, code.value]))

// What a limit field holds while it is not a whole number: the settings keep their last valid one.
type LimitName = 'triggeringsPerHour' | 'conversationsPerHour'

const unreadLimits = ref<Partial<Record<LimitName, string>>>({})
const changedSince = (snapshot: string) => draft.value !== snapshot || !!Object.keys(unreadLimits.value).length
const dirty = computed(() => !!original.value && changedSince(original.value))

const savedCode = computed(() => original.value ? JSON.parse(original.value)[1] as string : '')

// The usual settings have their own fields; each one is written into the JSON kept under Advanced.
const trigger = computed(() => fields.value ? readTrigger(fields.value.trigger) : undefined)
const triggers = computed(() => (catalog.value?.hooks ?? []).filter(hook => hook.trigger.type !== 'clock').map(hook => ({
  key: triggerKey(hook.trigger),
  source: hook.trigger.type === 'plugin' ? hook.instanceName ?? 'Plugin' : 'Conversations',
  title: hook.trigger.type === 'cairn' ? cairnHookTitles[hook.trigger.hook] ?? hook.title : hook.title,
  trigger: hook.trigger,
})))
const triggerSources = computed(() => Map.groupBy(triggers.value, entry => entry.source))
const triggerChoice = computed({
  get: () => {
    if (!trigger.value)
      return ''
    const key = triggerKey(trigger.value)
    return key === 'clock' || triggers.value.some(entry => entry.key === key) ? key : ''
  },
  set: (key) => {
    const chosen = key === 'clock'
      ? { type: 'clock', cron: '0 9 * * *', timezone: Intl.DateTimeFormat().resolvedOptions().timeZone }
      : triggers.value.find(entry => entry.key === key)?.trigger
    if (fields.value && chosen)
      fields.value.trigger = JSON.stringify(chosen)
  },
})
let ownClock = ''
const clockFields = ref(0)
const clock = computed({
  get: () => trigger.value?.type === 'clock' ? trigger.value : undefined,
  set: (value) => {
    if (fields.value && value) {
      ownClock = JSON.stringify(value)
      fields.value.trigger = ownClock
    }
  },
})
// The schedule fields read their trigger once: start them again when it changed elsewhere.
watch(() => fields.value?.trigger, (value) => {
  if (value === ownClock)
    return
  ownClock = ''
  clockFields.value++
}, { flush: 'sync' })

const limits = computed(() => fields.value ? optionLimits(fields.value.options) : undefined)
const description = computed(() => fields.value ? optionDescription(fields.value.options) : undefined)

function setLimit(name: LimitName, event: Event) {
  const { value, valueAsNumber } = event.target as HTMLInputElement
  const { [name]: _unread, ...others } = unreadLimits.value
  if (!fields.value)
    return
  if (Number.isInteger(valueAsNumber)) {
    unreadLimits.value = others
    fields.value.options = withOptions(fields.value.options, { limits: { [name]: valueAsNumber } })
  }
  else {
    unreadLimits.value = { ...others, [name]: value }
  }
}

function setDescription(event: Event) {
  if (fields.value)
    fields.value.options = withOptions(fields.value.options, { description: (event.target as HTMLTextAreaElement).value })
}

function legacyBuilder() {
  if (!catalog.value || rule.value || dirty.value)
    return
  fields.value = null
  code.value = starterCode(catalog.value, route.query.agent, route.query.instance)
  original.value = draft.value
}

const creationId = crypto.randomUUID()
const conflict = shallowRef<HookRule | null>(null)
const comparingConflict = ref(false)
const validationError = ref('')
const { pendingLeave, confirmLeave, resolveLeave } = useDiscardNavigation()
let disposed = false
let leavingAfterSave = false
let generation = 0
let timer: ReturnType<typeof setTimeout>

const ready = computed(() => !!definition.value && definition.value.code === code.value && !checking.value && !problems.value.length && (!rule.value || rule.value.allowed.edit))
const editor = ref<HTMLElement>()

async function discard() {
  if (!await confirmLeave())
    return
  const problem = rule.value && ruleCode(rule.value.definition).problem
  if (problem) {
    error.value = problem
    return
  }

  const [savedFields, source] = JSON.parse(original.value)
  fields.value = savedFields
  code.value = source
  unreadLimits.value = {}
  error.value = ''
  await nextTick()
  focusAndReveal(editor.value?.querySelector<HTMLElement>('textarea[aria-label="Rule code"]'))
}

const status = computed(() => checking.value
  ? { icon: LoaderCircle, text: 'Checking…', tone: 'bg-variant text-muted' }
  : ready.value
    ? { icon: Check, text: 'Valid rule', tone: 'bg-success-surface text-success' }
    : { icon: CircleAlert, text: 'Needs attention', tone: 'bg-danger-surface text-danger' })

const compiledHtml = computed(() => {
  if (!definition.value)
    return ''
  const json = JSON.stringify({ ...definition.value, code: undefined }, null, 2)
  return highlight(json, 'json')
})

/** A later version becomes the one the draft is compared with, and the one Discard returns to. */
function follow(saved: HookRule) {
  rule.value = saved
  original.value = JSON.stringify([
    saved.definition.handler ? handlerFields(saved.definition) : null,
    ruleCode(saved.definition).source,
  ])
}

async function load() {
  error.value = ''
  try {
    const [loadedCatalog, loadedRule] = await Promise.all([
      getHookRuleCatalog(api, {}),
      id.value ? getHookRule(api, { ruleId: id.value }) : Promise.resolve(null),
    ])
    catalog.value = loadedCatalog
    rule.value = loadedRule
    if (disposed)
      return
    if (loadedRule && !loadedRule.allowed.edit) {
      await router.replace({ path: '/rules', query: { rule: loadedRule.id } })
      return
    }

    if (!loadedRule && !loadedCatalog.agents.length) {
      error.value = 'You need access to an agent before creating a rule. Ask the owner to give you access.'
      return
    }

    const { source, problem } = loadedRule
      ? ruleCode(loadedRule.definition)
      : { source: 'await cairn.storeValue("lastRun", now)', problem: undefined }
    if (problem) {
      error.value = problem
      return
    }

    fields.value = loadedRule
      ? (loadedRule.definition.handler ? handlerFields(loadedRule.definition) : null)
      : handlerDraft(loadedCatalog, route.query.agent, route.query.instance)
    code.value = source
    original.value = draft.value
  }
  catch (cause) {
    error.value = (cause as Error).message
  }
}

function check(delay = 0) {
  const request = ++generation
  clearTimeout(timer)
  const source = code.value
  definition.value = null
  problems.value = []
  warnings.value = []
  validationError.value = ''
  checking.value = !!source.trim()
  if (!checking.value) {
    validationError.value = 'Enter JavaScript for this rule.'
    return
  }

  if (Object.keys(unreadLimits.value).length) {
    checking.value = false
    validationError.value = 'Enter whole numbers for the hourly limits.'
    return
  }

  if (fields.value && !fields.value.executionAgentId) {
    checking.value = false
    validationError.value = 'Choose the execution agent: the rule acts with its rights.'
    return
  }

  timer = setTimeout(async () => {
    try {
      const body = fields.value ? { definition: handlerRequest(fields.value, source) } : { code: source }
      const result = await validateHookRule(api, { ruleId: targetRuleId.value ?? creationId, ...body })
      if (request !== generation)
        return
      warnings.value = result.warnings
      problems.value = result.problems
      if (result.problems.length)
        return
      if (result.definition?.code !== source || !!result.definition.handler !== !!fields.value)
        throw new Error('The installation did not return this code. Check its version.')
      definition.value = result.definition
    }
    catch (cause) {
      if (request === generation)
        validationError.value = (cause as Error).message
    }
    finally {
      if (request === generation)
        checking.value = false
    }
  }, delay)
}

watch([draft, targetRuleId, unreadLimits], () => check(450), { flush: 'sync' })

async function save() {
  if (!definition.value || saving.value || !ready.value)
    return
  const submittedDraft = draft.value
  const submitted = JSON.parse(JSON.stringify(definition.value)) as HookRuleDefinition
  saving.value = true
  error.value = ''
  try {
    let saved: HookRule
    if (rule.value) {
      try {
        saved = await replaceHookRule(api, { ruleId: rule.value.id, revision: rule.value.revision, definition: submitted })
      }
      catch (cause) {
        if (!(cause instanceof ApiError) || cause.status !== 409)
          throw cause
        const latest = await getHookRule(api, { ruleId: rule.value.id })
        if (sameRuleDefinition(latest.definition, submitted)) {
          saved = latest
        }
        else {
          if (!latest.allowed.edit) {
            follow(latest)
            throw new Error('You can no longer edit this rule. Your draft is still here.')
          }

          if (latest.version !== rule.value.version) {
            conflict.value = latest
            return
          }

          rule.value = latest
          saved = await replaceHookRule(api, { ruleId: latest.id, revision: latest.revision, definition: submitted })
        }
      }
    }
    else {
      // The ID recovers an earlier commit. If nothing was created, only
      // the currently checked draft should be enabled.
      saved = await createHookRule(api, { creationId, definition: submitted, enabled: true })
    }

    rulePreview.clear()
    if (disposed)
      return
    if (typeof saved.id !== 'string' || !saved.id || !saved.definition || typeof saved.allowed?.edit !== 'boolean')
      throw new Error('The save response was incomplete. Your draft is still here; retry saving.')
    if (changedSince(submittedDraft) || !sameRuleDefinition(saved.definition, submitted)) {
      follow(saved)
      conflict.value = saved.allowed.edit ? saved : null
      error.value = 'Your save succeeded. Your later edits are preserved; save them as the next version.'
      return
    }

    const wasNew = !rule.value
    notify(wasNew ? 'Rule created' : 'Rule saved as a new version')
    analytics.track(wasNew ? 'rule_created' : 'rule_updated', {
      is_schedule: saved.definition.trigger.type === 'clock',
      from_template: false,
    })
    leavingAfterSave = true

    await router.push({ path: '/rules', query: { rule: saved.id } })
  }
  catch (e) {
    error.value = (e as Error).message
  }
  finally {
    saving.value = false
  }
}

function useLatest() {
  if (!conflict.value)
    return
  const { source, problem } = ruleCode(conflict.value.definition)
  if (problem) {
    error.value = problem
    return
  }

  rule.value = conflict.value
  fields.value = rule.value.definition.handler ? handlerFields(rule.value.definition) : null
  code.value = source
  original.value = draft.value
  unreadLimits.value = {}
  error.value = ''
  conflict.value = null
  comparingConflict.value = false
}

async function saveDraftOverLatest() {
  if (!conflict.value)
    return
  follow(conflict.value)
  conflict.value = null
  await save()
}

onMounted(load)

guardEditorNavigation(() => dirty.value && !leavingAfterSave, confirmLeave, 'id')

onBeforeUnmount(() => {
  disposed = true
  generation++
  clearTimeout(timer)
})
</script>

<template>
  <div ref="editor" class="rule-editor @container/editor flex min-h-0 min-w-0 flex-1 flex-col">
    <header class="flex min-h-16 flex-wrap items-center gap-x-2.5 gap-y-2 border-b border-line px-5 py-2.5 phone:px-0 phone:pt-0">
      <RouterLink
        :to="rule ? { path: '/rules', query: { rule: rule.id } } : '/rules'"
        class="grid size-9 shrink-0 place-items-center rounded-[11px] text-muted hover:bg-hover hover:text-ink phone:size-11"
        aria-label="Back to the rules"
        title="Back to the rules"
        data-editor-arrival-focus
      >
        <Icon :name="ArrowLeft" :size="19" />
      </RouterLink>
      <h1 class="min-w-0 truncate font-heading text-[17px]! font-bold! tracking-[-0.01em]! outline-none">
        {{ rule?.definition?.name || 'New rule' }}
      </h1>
      <span class="mr-auto shrink-0 rounded-lg bg-variant px-2 py-0.5 text-xs font-semibold text-muted">{{ rule ? dirty ? `Draft of version ${rule.version + 1}` : `Version ${rule.version}` : dirty ? 'Unsaved draft' : 'Draft' }}</span>
      <div class="flex flex-wrap items-center gap-2">
        <!-- A version saved meanwhile brings its own choices. -->
        <button
          v-if="dirty && !conflict"
          type="button"
          class="min-h-9 rounded-xl px-3 text-[13px] font-semibold text-muted hover:text-ink focus-visible:outline-2 focus-visible:outline-accent disabled:opacity-50 phone:min-h-11"
          :disabled="saving"
          @click="discard"
        >
          Discard
        </button>
        <UiButton v-if="original" :disabled="saving || checking" @click="check()">
          Check
        </UiButton>
        <UiButton variant="primary" :disabled="!ready || saving || !!conflict" @click="save">
          {{ saving ? 'Saving…' : rule ? `Save version ${rule.version + 1}` : 'Create rule' }}
        </UiButton>
      </div>
    </header>
    <UiAlert v-if="error" class="mx-5 mt-4 phone:mx-0">
      {{ error }} <UiButton v-if="!catalog" @click="load">
        Try again
      </UiButton>
    </UiAlert>
    <section v-if="conflict" class="mx-5 mt-4 grid max-h-[35vh] shrink-0 grid-cols-1 gap-3 overflow-y-auto rounded-2xl border border-line bg-soft p-4 phone:mx-0" role="alert">
      <p class="text-sm">
        Version {{ conflict.version }} was saved while you were editing. Your draft is preserved.
      </p>
      <div class="flex flex-wrap gap-2">
        <UiButton @click="comparingConflict = !comparingConflict">
          Review the saved version
        </UiButton>
        <UiButton @click="useLatest">
          Use the saved version
        </UiButton>
        <UiButton variant="primary" :disabled="!ready || saving" @click="saveDraftOverLatest">
          Save my draft as the next version
        </UiButton>
      </div>
      <SavedRuleCode v-if="comparingConflict" :definition="conflict.definition" class="text-xs" />
    </section>
    <p v-if="!original && !error" role="status" class="p-6 text-sm text-muted">
      Loading the rule…
    </p>
    <div v-if="catalog && original" class="grid min-h-0 flex-1 auto-rows-max grid-cols-1 content-start overflow-auto [scrollbar-width:thin] @min-[820px]/editor:content-stretch @min-[820px]/editor:grid-cols-[minmax(0,1fr)_23rem] @min-[820px]/editor:grid-rows-[minmax(0,1fr)] @min-[820px]/editor:overflow-hidden">
      <section aria-label="Code" class="flex min-w-0 flex-col bg-surface phone:mt-3 phone:overflow-hidden phone:rounded-2xl phone:border phone:border-line @min-[820px]/editor:min-h-0">
        <RuleCodeInput
          v-model="code"
          :handler="!!fields"
          :original="rule ? savedCode : undefined"
          @check="check()"
        />
        <div class="shrink-0 border-t @min-[820px]/editor:max-h-40 @min-[820px]/editor:overflow-auto border-line px-5 py-3 text-sm [scrollbar-width:thin]" aria-live="polite">
          <div class="flex flex-wrap items-center gap-x-3 gap-y-1">
            <span role="status" class="inline-flex shrink-0 items-center gap-1.5 rounded-full px-2.5 py-1 text-xs font-bold" :class="status.tone">
              <Icon :name="status.icon" :size="14" :class="{ 'animate-spin motion-reduce:animate-none': checking }" />{{ status.text }}
            </span>
            <span v-if="ready" class="min-w-0 truncate text-[13px] text-muted">{{ definition?.name }} · {{ catalog.agents.find(a => a.agentId === definition?.executionAgentId)?.name }} · {{ fields ? 'Event handler' : `${definition?.steps.length} top-level ${definition?.steps.length === 1 ? 'step' : 'steps'}` }}</span>
          </div>
          <p v-if="rule && rule.definition.code == null" class="mt-2 text-muted">
            {{ generatedSourceNotice }}
          </p>
          <div v-if="validationError" class="mt-2 text-danger" role="alert">
            {{ validationError }}
          </div>
          <p v-for="problem in problems" :key="problem.path + problem.message" class="mt-2 text-danger wrap-anywhere">
            <code>{{ problem.path }}</code> {{ problem.message }}
          </p>
          <p v-for="warning in warnings" :key="warning.message" class="mt-2">
            {{ warning.message }}
          </p>
        </div>
        <div class="shrink-0 px-5 pb-4 phone:px-3 phone:pb-3">
          <RuleDescribe
            :place="id ?? 'new'"
            :label="rule ? 'Ask for a change to this rule' : 'Describe the rule'"
            :placeholder="rule ? 'Ask Main to change this rule…' : 'Or describe the rule to Main…'"
            :prompt="words => rule ? `Change the rule “${rule.definition.name}”: ${words}` : `Create a rule: ${words}`"
          />
        </div>
      </section>
      <aside aria-label="Settings and reference" class="grid min-w-0 grid-cols-1 content-start gap-8 px-5 pt-5 pb-8 text-sm phone:px-0 @min-[820px]/editor:overflow-y-auto @min-[820px]/editor:border-l @min-[820px]/editor:border-line [scrollbar-width:thin]">
        <section v-if="fields" aria-labelledby="rule-runs-with" class="grid grid-cols-1 gap-3.5">
          <h2 id="rule-runs-with" class="text-lg! font-bold!">
            Runs with
          </h2>
          <label>Name <input v-model="fields.name" class="w-full" maxlength="100"></label>
          <label v-if="description != null">Description <textarea
            :value="description"
            rows="2"
            class="w-full"
            @input="setDescription"
          /></label>
          <label>When
            <select v-model="triggerChoice" class="w-full">
              <option disabled value="">{{ trigger ? 'An event that is no longer available' : 'Choose what starts the rule' }}</option>
              <option value="clock">On a schedule</option>
              <optgroup v-for="[source, entries] in triggerSources" :key="source" :label="source">
                <option v-for="entry in entries" :key="entry.key" :value="entry.key">{{ entry.title }}</option>
              </optgroup>
            </select>
          </label>
          <ClockScheduleFields
            v-if="clock"
            :key="clockFields"
            v-model="clock"
            class="rounded-2xl border border-line p-3.5"
          />
          <label>Execution agent
            <select v-model="fields.executionAgentId" class="w-full">
              <option disabled value="">Choose an agent</option>
              <option v-for="agent in catalog.agents" :key="agent.agentId" :value="agent.agentId">{{ agent.name }}</option>
            </select>
          </label>
          <div v-if="limits" class="grid grid-cols-2 gap-3">
            <label>Runs an hour
              <input
                type="number"
                min="1"
                :max="catalog.limits.maxTriggeringsPerHour"
                :value="unreadLimits.triggeringsPerHour ?? limits.triggeringsPerHour"
                :aria-invalid="unreadLimits.triggeringsPerHour != null || undefined"
                class="w-full"
                @input="setLimit('triggeringsPerHour', $event)"
              >
            </label>
            <label>Conversations an hour
              <input
                type="number"
                min="1"
                :max="catalog.limits.maxConversationsPerHour"
                :value="unreadLimits.conversationsPerHour ?? limits.conversationsPerHour"
                :aria-invalid="unreadLimits.conversationsPerHour != null || undefined"
                class="w-full"
                @input="setLimit('conversationsPerHour', $event)"
              >
            </label>
          </div>
          <p v-else class="text-[13px] text-danger">
            The settings under Advanced are not valid JSON.
          </p>
          <details class="rounded-2xl border border-line bg-surface p-3.5">
            <summary class="cursor-pointer font-semibold">
              Advanced
            </summary>
            <div class="mt-3 grid grid-cols-1 gap-3">
              <label>Trigger (JSON)
                <input v-model="fields.trigger" class="w-full font-mono text-xs" spellcheck="false">
              </label>
              <label>Rule settings
                <textarea
                  v-model="fields.options"
                  rows="10"
                  class="w-full font-mono text-xs"
                  spellcheck="false"
                  @input="unreadLimits = {}"
                />
              </label>
            </div>
          </details>
        </section>
        <RuleTrial
          :definition="ready ? definition ?? undefined : undefined"
          :rule-id="rule?.id"
          :catalog="catalog"
          :agent-name="agentId => catalog?.agents.find(agent => agent.agentId === agentId)?.name ?? 'an agent'"
          heading="h2"
        />
        <section aria-labelledby="rule-reference" class="grid grid-cols-1 gap-3">
          <div class="flex items-center gap-1">
            <h2 id="rule-reference" class="text-lg! font-bold!">
              Reference
            </h2>
            <UiHelp about="Reference" :text="referenceHelp" />
          </div>
          <button
            v-if="fields && !rule && !dirty"
            type="button"
            class="text-sm underline"
            @click="legacyBuilder"
          >
            Use legacy builder
          </button>
          <ClockPreview
            v-if="!fields && definition?.trigger.type === 'clock' && definition.trigger.cron"
            :cron="definition.trigger.cron"
            :timezone="definition.trigger.timezone"
          />
          <details v-if="compiledHtml" class="rounded-2xl border border-line bg-surface p-3.5">
            <summary class="cursor-pointer font-semibold">
              {{ fields ? 'Checked settings' : 'Compiled rule' }}
            </summary>
            <pre class="mt-3 overflow-x-auto text-xs" v-html="compiledHtml" />
          </details>
          <details class="rounded-2xl border border-line bg-surface p-3.5" open>
            <summary class="cursor-pointer font-semibold">
              Helpers
            </summary>
            <code v-for="signature in fields ? handlerSignatures : signatures" :key="signature" class="mt-2 block text-xs wrap-anywhere">{{ signature }}</code>
          </details>
          <details class="rounded-2xl border border-line bg-surface p-3.5">
            <summary class="cursor-pointer font-semibold">
              Agents
            </summary>
            <p v-for="agent in catalog.agents" :key="agent.agentId" class="mt-3">
              {{ agent.name }}<code class="block select-all text-xs wrap-anywhere">{{ agent.agentId }}</code>
            </p>
          </details>
          <details v-for="(items, title) in fields ? { Hooks: catalog.hooks, Tools: catalog.tools } : { Hooks: catalog.hooks, Tools: catalog.tools, Actions: catalog.actions, Conditions: catalog.conditions, Operators: catalog.operators, Variables: catalog.variables, Functions: catalog.functions }" :key="title" class="rounded-2xl border border-line bg-surface p-3.5">
            <summary class="cursor-pointer font-semibold">
              {{ title }} ({{ items?.length }})
            </summary>
            <pre class="mt-3 overflow-x-auto text-xs">{{ JSON.stringify(items, null, 2) }}</pre>
          </details>
          <details class="rounded-2xl border border-line bg-surface p-3.5">
            <summary class="cursor-pointer font-semibold">
              Limits
            </summary>
            <pre class="mt-3 overflow-x-auto text-xs">{{ JSON.stringify(catalog.limits, null, 2) }}</pre>
          </details>
        </section>
      </aside>
    </div>
    <Modal v-if="pendingLeave" title="Discard your unsaved changes?" @close="resolveLeave(false)">
      <div class="px-6 py-5 text-sm text-muted">
        Your rule has changes that have not been saved yet.
      </div>
      <footer class="flex justify-end gap-2 border-t border-line px-6 py-4">
        <UiButton @click="resolveLeave(false)">
          Keep editing
        </UiButton>
        <UiButton variant="danger" @click="resolveLeave(true)">
          Discard changes
        </UiButton>
      </footer>
    </Modal>
  </div>
</template>
