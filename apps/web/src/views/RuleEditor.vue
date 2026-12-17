<script setup lang="ts">
import type { HookRule } from '../../../../packages/contracts/generated/typescript/HookRule'
import type { HookRuleCatalog } from '../../../../packages/contracts/generated/typescript/HookRuleCatalog'
import type { HookRuleDefinition } from '../../../../packages/contracts/generated/typescript/HookRuleDefinition'
import type { HookRuleProblem } from '../../../../packages/contracts/generated/typescript/HookRuleProblem'
import type { HookRuleWarning } from '../../../../packages/contracts/generated/typescript/HookRuleWarning'
import {
  computed,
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
import { api, ApiError, notify } from '../api'
import ClockPreview from '../components/ClockPreview.vue'
import Icon from '../components/Icon.vue'
import Modal from '../components/Modal.vue'
import SavedRuleCode from '../components/SavedRuleCode.vue'
import UiAlert from '../components/UiAlert.vue'
import UiButton from '../components/UiButton.vue'
import { guardEditorNavigation, useDiscardNavigation } from '../discard-navigation'
import { sameRuleDefinition } from '../hook-rules'
import { ArrowLeft } from '../icons'
import { rulePreview } from '../page-previews'
import {
  generatedSourceNotice,
  ruleCode,
  signatures,
  starterCode,
} from '../rule-code'

const route = useRoute()
const router = useRouter()
const id = computed(() => typeof route.params.id === 'string' ? route.params.id : null)
// Definitions contain arbitrary JSON, including keys Vue treats as ref metadata.
const catalog = shallowRef<HookRuleCatalog | null>(null)
const rule = shallowRef<HookRule | null>(null)
const definition = shallowRef<HookRuleDefinition | null>(null)
const problems = ref<HookRuleProblem[]>([])
const warnings = ref<HookRuleWarning[]>([])
const checking = ref(false)
const saving = ref(false)
const error = ref('')
const code = ref('')
const original = ref('')
const creationId = crypto.randomUUID()
const creationDefinition = shallowRef<HookRuleDefinition | null>(null)
const conflict = shallowRef<HookRule | null>(null)
const comparingConflict = ref(false)
const validationError = ref('')
const { pendingLeave, confirmLeave, resolveLeave } = useDiscardNavigation()
let disposed = false
let leavingAfterSave = false
let generation = 0
let timer: ReturnType<typeof setTimeout>

const ready = computed(() => !!definition.value && definition.value.code === code.value && !checking.value && !problems.value.length && (!rule.value || rule.value.allowed.edit))
const compiled = computed(() => {
  if (!definition.value)
    return ''
  return JSON.stringify({ ...definition.value, code: undefined }, null, 2)
})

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
      : { source: starterCode(loadedCatalog, route.query.agent, route.query.instance), problem: undefined }
    if (problem) {
      error.value = problem
      return
    }

    code.value = source
    original.value = source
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
    validationError.value = 'Enter JavaScript that returns a rule.'
    return
  }

  timer = setTimeout(async () => {
    try {
      const result = await validateHookRule(api, { ruleId: id.value, code: source })
      if (request !== generation)
        return
      warnings.value = result.warnings
      problems.value = result.problems
      if (result.problems.length)
        return
      if (result.definition?.code !== source)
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

watch(code, () => check(450), { flush: 'sync' })

async function save() {
  if (!definition.value || saving.value || !ready.value)
    return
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
            rule.value = latest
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
      creationDefinition.value ??= submitted
      try {
        saved = await createHookRule(api, { creationId, definition: creationDefinition.value, enabled: true })
      }
      catch (cause) {
        if (cause instanceof ApiError && cause.status >= 400 && cause.status < 500 && cause.status !== 408)
          creationDefinition.value = null
        throw cause
      }
    }

    rulePreview.clear()
    if (disposed)
      return
    if (typeof saved.id !== 'string' || !saved.id || !saved.definition || typeof saved.allowed?.edit !== 'boolean')
      throw new Error('The save response was incomplete. Your draft is still here; retry saving.')
    if (code.value !== submitted.code || !sameRuleDefinition(saved.definition, submitted)) {
      rule.value = saved
      conflict.value = saved.allowed.edit ? saved : null
      error.value = 'Your save succeeded. Your later edits are preserved; save them as the next version.'
      return
    }

    notify(rule.value ? 'Rule saved as a new version' : 'Rule created')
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
  code.value = source
  original.value = code.value
  error.value = ''
  conflict.value = null
  comparingConflict.value = false
}

async function saveDraftOverLatest() {
  if (!conflict.value)
    return
  rule.value = conflict.value
  conflict.value = null
  await save()
}

onMounted(() => {
  window.addEventListener('beforeunload', beforeUnload)
  void load()
})

guardEditorNavigation(() => leavingAfterSave || code.value === original.value || confirmLeave(), 'id')

function beforeUnload(event: BeforeUnloadEvent) {
  if (!leavingAfterSave && code.value !== original.value)
    event.preventDefault()
}

onBeforeUnmount(() => {
  disposed = true
  generation++
  clearTimeout(timer)
  window.removeEventListener('beforeunload', beforeUnload)
})
</script>

<template>
  <div class="rule-editor flex min-h-0 min-w-0 flex-1 flex-col gap-3">
    <header class="flex flex-wrap items-center gap-2 border-b border-line pb-3">
      <RouterLink
        :to="rule ? { path: '/rules', query: { rule: rule.id } } : '/rules'"
        class="grid size-10 shrink-0 place-items-center rounded-full border border-line text-ink hover:bg-hover"
        aria-label="Back to the rules"
        data-editor-arrival-focus
      >
        <Icon :name="ArrowLeft" :size="18" />
      </RouterLink>

      <div class="min-w-0 flex-1">
        <h1 class="m-0! truncate text-base! font-semibold">
          {{ rule?.definition?.name || 'New rule' }}
        </h1>
        <span class="text-xs text-muted">{{ rule ? `Version ${rule.version}` : 'JavaScript' }}{{ code !== original ? ' · Unsaved' : '' }}</span>
      </div>
      <UiButton v-if="original" :disabled="saving || checking" @click="check()">
        Check
      </UiButton>
      <UiButton variant="primary" :disabled="!ready || saving || !!conflict" @click="save">
        {{ saving ? 'Saving…' : rule ? 'Save version' : 'Create rule' }}
      </UiButton>
    </header>
    <UiAlert v-if="error">
      {{ error }} <UiButton v-if="!catalog" @click="load">
        Try again
      </UiButton>
    </UiAlert>
    <section v-if="conflict" class="mt-3 grid max-h-[35vh] shrink-0 gap-3 overflow-y-auto rounded-2xl border border-accent/30 bg-raised p-4" role="alert">
      <p class="m-0! text-sm">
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
    <div v-if="catalog && original" class="grid min-h-0 flex-1 gap-4 overflow-auto lg:grid-cols-[minmax(0,1fr)_20rem]">
      <section class="flex min-h-[24rem] min-w-0 flex-col overflow-hidden rounded-2xl border border-line bg-raised">
        <div class="flex items-center justify-between gap-2 border-b border-line px-4 py-3 text-xs">
          <span class="font-mono font-semibold">rule.js</span>
          <span role="status" :class="ready ? 'text-success' : 'text-muted'">{{ checking ? 'Checking…' : ready ? 'Valid rule' : 'Needs attention' }}</span>
        </div>
        <textarea
          v-model="code"
          aria-label="Rule code"
          wrap="off"
          autocomplete="off"
          autocapitalize="off"
          spellcheck="false"
          class="min-h-56 w-full flex-1 resize-none rounded-none! border-0! bg-transparent! p-4! font-mono! text-sm! leading-6! text-ink [tab-size:2] focus-visible:outline-accent"
          @keydown.ctrl.enter.prevent="check()"
          @keydown.meta.enter.prevent="check()"
        />
        <div class="max-h-40 overflow-auto border-t border-line px-4 py-3 text-sm" aria-live="polite">
          <p v-if="rule && rule.definition.code == null" class="m-0! text-muted">
            {{ generatedSourceNotice }}
          </p>
          <div v-if="validationError" class="text-danger" role="alert">
            {{ validationError }}
          </div>
          <p v-for="problem in problems" :key="problem.path + problem.message" class="m-0! text-danger">
            <code>{{ problem.path }}</code> {{ problem.message }}
          </p>
          <p v-for="warning in warnings" :key="warning.message" class="m-0!">
            {{ warning.message }}
          </p>
          <span v-if="ready" class="text-muted">{{ definition?.name }} · {{ catalog.agents.find(a => a.agentId === definition?.executionAgentId)?.name }} · {{ definition?.steps.length }} top-level {{ definition?.steps.length === 1 ? 'step' : 'steps' }}</span>
        </div>
      </section>
      <aside class="min-w-0 space-y-3 pb-5 text-sm lg:overflow-auto">
        <h2 class="m-0! text-base! font-semibold">
          Rule reference
        </h2>
        <p class="text-muted">
          JavaScript builds the rule when you check and save. Use <code>cel('payload.field')</code> or <code>template()</code> for event data. Checking runs no actions.
        </p>
        <ClockPreview
          v-if="definition?.trigger.type === 'clock' && definition.trigger.cron"
          :cron="definition.trigger.cron"
          :timezone="definition.trigger.timezone"
        />
        <details v-if="compiled" class="rounded-xl border border-line p-3">
          <summary class="cursor-pointer font-semibold">
            Compiled rule
          </summary>
          <pre class="mt-3 overflow-x-auto text-xs">{{ compiled }}</pre>
        </details>
        <details class="rounded-xl border border-line p-3" open>
          <summary class="cursor-pointer font-semibold">
            Helpers
          </summary>
          <code v-for="signature in signatures" :key="signature" class="mt-2 block text-xs wrap-anywhere">{{ signature }}</code>
        </details>
        <details class="rounded-xl border border-line p-3">
          <summary class="cursor-pointer font-semibold">
            Agents
          </summary>
          <p v-for="agent in catalog.agents" :key="agent.agentId" class="mt-3">
            {{ agent.name }}<code class="block select-all text-xs wrap-anywhere">{{ agent.agentId }}</code>
          </p>
        </details>
        <details v-for="(items, title) in { Hooks: catalog.hooks, Tools: catalog.tools, Actions: catalog.actions, Conditions: catalog.conditions, Operators: catalog.operators, Variables: catalog.variables, Functions: catalog.functions }" :key="title" class="rounded-xl border border-line p-3">
          <summary class="cursor-pointer font-semibold">
            {{ title }} ({{ items.length }})
          </summary>
          <pre class="mt-3 overflow-x-auto text-xs">{{ JSON.stringify(items, null, 2) }}</pre>
        </details>
        <details class="rounded-xl border border-line p-3">
          <summary class="cursor-pointer font-semibold">
            Limits
          </summary>
          <pre class="mt-3 overflow-x-auto text-xs">{{ JSON.stringify(catalog.limits, null, 2) }}</pre>
        </details>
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
