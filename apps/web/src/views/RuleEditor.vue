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
  handlerDraft,
  handlerFields,
  handlerRequest,
  handlerSignatures,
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
const draft = computed(() => JSON.stringify([fields.value, code.value]))
const dirty = computed(() => !!original.value && draft.value !== original.value)

const editor = ref<HTMLTextAreaElement>()
const caret = ref(-1)
const prefix = computed(() => {
  if (!fields.value || caret.value < 0 || /[\w$]/.test(code.value[caret.value] ?? ''))
    return null
  return /\bcairn\.([a-z]*)$/i.exec(code.value.slice(Math.max(0, caret.value - 32), caret.value))?.[1] ?? null
})
const completions = computed(() => prefix.value === null
  ? []
  : handlerSignatures
      .map(signature => signature.slice('await cairn.'.length).split('(')[0])
      .filter(name => name.startsWith(prefix.value ?? '') && name !== prefix.value))

function updateCaret() {
  const field = editor.value
  caret.value = field && field.selectionStart === field.selectionEnd ? field.selectionStart : -1
}

async function complete(name: string) {
  if (prefix.value === null)
    return
  const start = caret.value - prefix.value.length
  const suffix = code.value.slice(caret.value)
  code.value = code.value.slice(0, start) + name + (suffix.startsWith('(') ? '' : '()') + suffix
  const position = start + name.length + 1
  caret.value = -1
  await nextTick()
  editor.value?.focus()
  editor.value?.setSelectionRange(position, position)
}

function legacyBuilder() {
  if (!catalog.value || rule.value || draft.value !== original.value)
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

watch([draft, targetRuleId], () => check(450), { flush: 'sync' })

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
      // The ID recovers an earlier commit. If nothing was created, only
      // the currently checked draft should be enabled.
      saved = await createHookRule(api, { creationId, definition: submitted, enabled: true })
    }

    rulePreview.clear()
    if (disposed)
      return
    if (typeof saved.id !== 'string' || !saved.id || !saved.definition || typeof saved.allowed?.edit !== 'boolean')
      throw new Error('The save response was incomplete. Your draft is still here; retry saving.')
    if (draft.value !== submittedDraft || !sameRuleDefinition(saved.definition, submitted)) {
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
  fields.value = rule.value.definition.handler ? handlerFields(rule.value.definition) : null
  code.value = source
  original.value = draft.value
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

guardEditorNavigation(() => leavingAfterSave || !dirty.value || confirmLeave(), 'id')

function beforeUnload(event: BeforeUnloadEvent) {
  if (!leavingAfterSave && dirty.value)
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
        <span class="text-xs text-muted">{{ rule ? `Version ${rule.version}` : 'JavaScript' }}{{ dirty ? ' · Unsaved' : '' }}</span>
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
        <div v-if="fields" class="grid max-h-64 shrink-0 gap-2 overflow-auto border-b border-line p-3 text-sm">
          <div class="grid gap-2 sm:grid-cols-2">
            <label>Name <input v-model="fields.name" class="w-full" maxlength="100"></label>
            <label>Execution agent
              <select v-model="fields.executionAgentId" class="w-full">
                <option disabled value="">Choose an agent</option>
                <option v-for="agent in catalog.agents" :key="agent.agentId" :value="agent.agentId">{{ agent.name }}</option>
              </select>
            </label>
          </div>
          <label>Trigger (JSON)
            <input v-model="fields.trigger" class="w-full font-mono text-xs" spellcheck="false">
          </label>
          <details>
            <summary class="cursor-pointer">
              Description, limits and allowed targets
            </summary>
            <textarea
              v-model="fields.options"
              aria-label="Rule settings"
              rows="10"
              class="w-full font-mono text-xs"
              spellcheck="false"
            />
          </details>
        </div>
        <div v-if="completions.length" class="flex flex-wrap gap-2 px-4 py-2">
          <button
            v-for="name in completions"
            :key="name"
            type="button"
            class="rounded-lg bg-hover px-2 py-1 font-mono text-xs"
            @click="complete(name)"
          >
            {{ name }}()
          </button>
        </div>
        <textarea
          ref="editor"
          v-model="code"
          aria-label="Rule code"
          wrap="off"
          autocomplete="off"
          autocapitalize="off"
          spellcheck="false"
          class="min-h-56 w-full flex-1 resize-none rounded-none! border-0! bg-transparent! p-4! font-mono! text-sm! leading-6! text-ink [tab-size:2] focus-visible:outline-accent"
          @input="updateCaret"
          @click="updateCaret"
          @keyup="updateCaret"
          @select="updateCaret"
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
          <span v-if="ready" class="text-muted">{{ definition?.name }} · {{ catalog.agents.find(a => a.agentId === definition?.executionAgentId)?.name }} · {{ fields ? 'Event handler' : `${definition?.steps.length} top-level ${definition?.steps.length === 1 ? 'step' : 'steps'}` }}</span>
        </div>
      </section>
      <aside class="min-w-0 space-y-3 pb-5 text-sm lg:overflow-auto">
        <h2 class="m-0! text-base! font-semibold">
          Rule reference
        </h2>
        <p v-if="fields" class="text-muted">
          JavaScript runs on each event. Use payload, event, values and now (Unix milliseconds).
          Await each call. Checking runs no actions. Add { "instanceId": "…", "tool": "…" } to handler.tools before calling a plugin.
          Set handler.startAgentId or handler.projectId to override the default launch.
        </p>
        <button
          v-if="fields && !rule && draft === original"
          type="button"
          class="text-sm underline"
          @click="legacyBuilder"
        >
          Use legacy builder
        </button>
        <p v-if="!fields" class="text-muted">
          JavaScript builds the rule when you check and save. Use <code>cel('payload.field')</code> or <code>template()</code> for event data. Checking runs no actions.
        </p>
        <ClockPreview
          v-if="definition?.trigger.type === 'clock' && definition.trigger.cron"
          :cron="definition.trigger.cron"
          :timezone="definition.trigger.timezone"
        />
        <details v-if="compiled" class="rounded-xl border border-line p-3">
          <summary class="cursor-pointer font-semibold">
            {{ fields ? 'Checked settings' : 'Compiled rule' }}
          </summary>
          <pre class="mt-3 overflow-x-auto text-xs">{{ compiled }}</pre>
        </details>
        <details class="rounded-xl border border-line p-3" open>
          <summary class="cursor-pointer font-semibold">
            Helpers
          </summary>
          <code v-for="signature in fields ? handlerSignatures : signatures" :key="signature" class="mt-2 block text-xs wrap-anywhere">{{ signature }}</code>
        </details>
        <details class="rounded-xl border border-line p-3">
          <summary class="cursor-pointer font-semibold">
            Agents
          </summary>
          <p v-for="agent in catalog.agents" :key="agent.agentId" class="mt-3">
            {{ agent.name }}<code class="block select-all text-xs wrap-anywhere">{{ agent.agentId }}</code>
          </p>
        </details>
        <details v-for="(items, title) in fields ? { Hooks: catalog.hooks, Tools: catalog.tools } : { Hooks: catalog.hooks, Tools: catalog.tools, Actions: catalog.actions, Conditions: catalog.conditions, Operators: catalog.operators, Variables: catalog.variables, Functions: catalog.functions }" :key="title" class="rounded-xl border border-line p-3">
          <summary class="cursor-pointer font-semibold">
            {{ title }} ({{ items?.length }})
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
