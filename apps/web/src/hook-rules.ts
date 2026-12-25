import type { HookRuleBlockKind } from '../../../packages/contracts/generated/typescript/HookRuleBlockKind'
import type { HookRuleCatalog } from '../../../packages/contracts/generated/typescript/HookRuleCatalog'
import type { HookRuleDefinition } from '../../../packages/contracts/generated/typescript/HookRuleDefinition'
import type { HookRuleSummary } from '../../../packages/contracts/generated/typescript/HookRuleSummary'
import type { HookRuleTrigger } from '../../../packages/contracts/generated/typescript/HookRuleTrigger'
import type { HookRuleTriggeringStatus } from '../../../packages/contracts/generated/typescript/HookRuleTriggeringStatus'
import type { RuleCatalogHook } from '../../../packages/contracts/generated/typescript/RuleCatalogHook'
import type { RuleCondition } from '../../../packages/contracts/generated/typescript/RuleCondition'
import type { RuleNode } from '../../../packages/contracts/generated/typescript/RuleNode'
import { scheduleTimeFormatter } from './schedule-time'

export const cairnHookTitles: Record<string, string> = {
  replyReady: 'Reply ready',
  questionAsked: 'Question asked',
  progress: 'Progress',
  ended: 'Turn ended',
}

export const blockTitles: Record<HookRuleBlockKind, string> = {
  disabled: 'Disabled',
  emergencyPaused: 'Paused by the owner',
  budgetExhausted: 'Hourly limit reached',
  rightsLost: 'Rights lost',
  membershipEnded: 'Creator left',
}

export const blockLifters: Record<HookRuleBlockKind, string> = {
  disabled: 'Its creator can enable it.',
  emergencyPaused: 'Only the installation owner can resume it.',
  budgetExhausted: 'Its creator or the owner can resume it.',
  rightsLost: 'It resumes by itself once the right returns, or when its creator edits it.',
  membershipEnded: 'It never resumes: duplicate it to use it again.',
}

/** Whether a switch says everything: a rule stopped for another reason is explained on its own page. */
export function canToggleRule(rule: HookRuleSummary) {
  return rule.blocks.length === 0 ? rule.allowed.disable : rule.blocks.length === 1 && rule.blocks[0]!.kind === 'disabled' && rule.allowed.enable
}

export const statusTitles: Record<HookRuleTriggeringStatus, string> = {
  running: 'Running',
  waiting: 'Waiting',
  retrying: 'Retrying',
  completed: 'Completed',
  failed: 'Failed',
  stopped: 'Stopped',
}

export function statusTone(status: HookRuleTriggeringStatus) {
  if (status === 'completed')
    return 'success'
  if (status === 'failed')
    return 'danger'
  if (status === 'stopped')
    return 'muted'
  return 'active'
}

export function triggerKey(trigger: HookRuleTrigger) {
  if (trigger.type === 'clock')
    return 'clock'
  return trigger.type === 'plugin' ? `plugin:${trigger.instanceId}:${trigger.hook}` : `cairn:${trigger.hook}`
}

export function catalogHook(catalog: HookRuleCatalog | null, trigger: HookRuleTrigger): RuleCatalogHook | undefined {
  return catalog?.hooks.find(hook => triggerKey(hook.trigger) === triggerKey(trigger))
}

export function describeTrigger(trigger: HookRuleTrigger, catalog: HookRuleCatalog | null) {
  const hook = catalogHook(catalog, trigger)
  if (trigger.type === 'clock') {
    const timing = trigger.cron ?? (trigger.at == null ? '' : scheduleTimeFormatter(trigger.timezone, 'medium')(trigger.at))
    return { title: timing ? `Schedule · ${timing} (${trigger.timezone})` : 'Clock', source: 'Cairn', description: hook?.description ?? '' }
  }

  if (trigger.type === 'cairn') {
    return { title: cairnHookTitles[trigger.hook] ?? trigger.hook, source: 'Cairn', description: hook?.description ?? '' }
  }

  return {
    title: hook?.title ?? trigger.hook,
    source: hook?.instanceName ?? 'Plugin instance',
    description: hook?.description ?? '',
  }
}

// Only schema-level optional fields are normalized. Literal JSON data, including
// null properties, keeps its exact meaning.
export function sameRuleDefinition(left: HookRuleDefinition, right: HookRuleDefinition): boolean {
  const present = <T extends object>(value: T) => Object.fromEntries(Object.entries(value).filter(([, item]) => item !== null))
  const condition = (value: RuleCondition): object => {
    if (value.type === 'all' || value.type === 'any')
      return { ...present(value), conditions: value.conditions.map(condition) }
    if (value.type === 'not')
      return { ...present(value), condition: condition(value.condition) }
    return present(value)
  }

  const node = (value: RuleNode): object => {
    const fields = present(value)
    if (fields.label === '')
      delete fields.label
    if (value.type === 'if') {
      return {
        ...fields,
        condition: condition(value.condition),
        then: value.then.map(node),
        otherwise: value.otherwise.map(node),
      }
    }

    if (value.type === 'forEach')
      return { ...fields, body: value.body.map(node) }
    return { ...fields, action: present(value.action) }
  }

  const stable = (value: HookRuleDefinition) => JSON.stringify({ ...value, steps: value.steps.map(node) }, (_key, entry) =>
    entry && typeof entry === 'object' && !Array.isArray(entry)
      ? Object.fromEntries(Object.entries(entry).sort(([a], [b]) => a.localeCompare(b)))
      : entry)
  return stable(left) === stable(right)
}

export function relativeTime(at: number, now = Date.now()) {
  const seconds = Math.round((now - at) / 1000)
  if (seconds < 45)
    return 'just now'
  if (seconds < 3600)
    return `${Math.round(seconds / 60)} min ago`
  if (seconds < 86400)
    return `${Math.round(seconds / 3600)} h ago`
  return new Date(at).toLocaleDateString(undefined, { day: 'numeric', month: 'short' })
}
