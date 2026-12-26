<script setup lang="ts">
import type { RouteLocationRaw } from 'vue-router'
import type { HookRuleCatalog } from '../../../../packages/contracts/generated/typescript/HookRuleCatalog'
import type { HookRuleSummary } from '../../../../packages/contracts/generated/typescript/HookRuleSummary'
import {
  inject,
  onBeforeUnmount,
  onMounted,
  ref,
  shallowRef,
  useId,
} from 'vue'
import { getHookRuleCatalog } from '../../../../packages/contracts/generated/getHookRuleCatalog'
import { setHookRuleEnabled } from '../../../../packages/contracts/generated/setHookRuleEnabled'
import { analytics } from '../analytics'
import { api, notify } from '../api'
import { blockTitles, canToggleRule, describeTrigger } from '../hook-rules'
import { useSectionFocus } from '../navigation-focus'
import { rulePreview } from '../page-previews'
import { recurrence } from '../rule-agenda'
import { upcomingTime } from '../time'
import { workspaceFilKey } from '../workspace-actions'
import UiAlert from './UiAlert.vue'
import UiSwitch from './UiSwitch.vue'
import WorkspaceLink from './WorkspaceLink.vue'

// The rules that start work for one agent or in one project, with their switch. The slot says what none means.
const props = defineProps<{
  title: string
  name: string
  read: () => Promise<HookRuleSummary[]>
  /** The Rules page narrowed to them: only the first ones are then listed here. */
  all?: RouteLocationRaw
}>()
const shell = inject(workspaceFilKey)!
const id = useId()
const root = ref<HTMLElement>()
const heading = ref<HTMLElement>()
useSectionFocus(root, () => heading.value)
const SHOWN = 6
const moment = (at: number) => upcomingTime(at, shell.now.value)

const rules = shallowRef<HookRuleSummary[]>([])
const catalog = shallowRef<HookRuleCatalog | null>(null)
const rulesError = ref('')
const rulesLoaded = ref(false)
let disposed = false
onBeforeUnmount(() => disposed = true)

async function loadRules() {
  rulesError.value = ''
  rulesLoaded.value = false
  try {
    const found = await props.read()
    // Only a plugin names its own events.
    const names = found.some(rule => rule.trigger.type === 'plugin') ? await getHookRuleCatalog(api, {}).catch(() => null) : null
    if (disposed)
      return
    catalog.value = names
    // The rules on screen keep their place when one is switched off, so it can be switched back.
    const places = new Map(rules.value.map((rule, index) => [rule.id, index]))
    rules.value = found.toSorted((a, b) => (places.get(a.id) ?? places.size) - (places.get(b.id) ?? places.size)
      || Number(!!a.blocks.length) - Number(!!b.blocks.length) || a.name.localeCompare(b.name))
  }
  catch (error) {
    if (!disposed)
      rulesError.value = (error as Error).message || 'Rules could not be loaded.'
  }
  finally {
    rulesLoaded.value = true
  }
}

onMounted(loadRules)

function ruleState(rule: HookRuleSummary) {
  if (rule.blocks.length)
    return blockTitles[rule.blocks[0]!.kind]
  if (rule.trigger.type !== 'clock')
    return describeTrigger(rule.trigger, catalog.value).title
  return [recurrence(rule.trigger.cron), rule.nextRun ? `next ${moment(rule.nextRun)}` : ''].filter(Boolean).join(' · ')
}

const toggling = ref<string>()

async function toggle(rule: HookRuleSummary) {
  if (toggling.value)
    return

  const enabled = !!rule.blocks.length
  toggling.value = rule.id
  try {
    await setHookRuleEnabled(api, { ruleId: rule.id, enabled })
    analytics.track('rule_toggled', { enabled })
    rulePreview.clear()
    await loadRules()
    notify(enabled ? 'Rule enabled' : 'Rule disabled')
  }
  catch (error) {
    notify((error as Error).message)
  }
  finally {
    toggling.value = undefined
  }
}
</script>

<template>
  <section ref="root" :aria-labelledby="`${id}-rules`">
    <div class="flex items-center gap-3">
      <h2
        :id="`${id}-rules`"
        ref="heading"
        tabindex="-1"
        class="flex-1 text-base! font-bold! outline-none"
      >
        {{ title }}
      </h2>
      <RouterLink
        v-if="all && rules.length"
        :to="all"
        class="inline-flex min-h-9 items-center rounded-lg px-2.5 text-[13px] font-semibold text-muted hover:bg-hover hover:text-ink phone:min-h-11"
      >
        All<span class="sr-only"> rules of {{ name }}</span>
      </RouterLink>
    </div>
    <UiAlert v-if="rulesError" class="my-2">
      {{ rulesError }}
      <button type="button" class="font-semibold underline" @click="loadRules">
        Try again
      </button>
    </UiAlert>
    <ul v-else-if="rules.length" class="divide-y divide-line">
      <li v-for="rule in all ? rules.slice(0, SHOWN) : rules" :key="rule.id" class="flex min-h-14 items-center gap-3 py-2">
        <WorkspaceLink :to="`/rules?rule=${rule.id}`" class="min-w-0 flex-1 rounded-lg hover:text-accent">
          <span class="block truncate text-[13px] font-semibold">{{ rule.name }}</span>
          <span class="block truncate text-xs text-muted">{{ ruleState(rule) }}</span>
        </WorkspaceLink>
        <UiSwitch
          v-if="canToggleRule(rule)"
          :label="`Enable ${rule.name}`"
          :model-value="!rule.blocks.length"
          :disabled="!!toggling"
          @update:model-value="toggle(rule)"
        />
      </li>
    </ul>
    <p v-else-if="rulesLoaded" class="mt-1 text-[13px] leading-relaxed text-muted">
      <slot />
    </p>
  </section>
</template>
