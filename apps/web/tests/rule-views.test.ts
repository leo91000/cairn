import { expect, it, vi } from 'vitest'
import * as vue from 'vue'
import * as hookRules from '../src/hook-rules'
import * as ruleCalendar from '../src/rule-calendar'
import * as ruleCode from '../src/rule-code'
import { setupComponent } from './setup-component'

it('polls the rule list and selection independently without superseding slow reads', async () => {
  let poll = () => {}
  const summaries = Promise.withResolvers<unknown>()
  const selected = Promise.withResolvers<unknown>()
  const list = vi.fn(() => summaries.promise)
  const get = vi.fn(() => selected.promise)
  const view = setupComponent('views/Rules.vue', {
    'vue': {
      ...vue,
      inject: () => vue.ref(false),
      useTemplateRef: () => vue.ref(),
      useId: () => 'sheet',
      watch() {},
      onMounted: (callback: () => void) => callback(),
      onBeforeUnmount() {},
    },
    'vue-router': { useRoute: () => ({ query: { rule: 'one' } }), useRouter() {} },
    '../api': { state: {} },
    '../rule-calendar': ruleCalendar,
    '../rule-runs': { useRuleRuns: () => ({ load() {} }) },
    '../page-previews': { pageSession: vue.ref('session'), rulePreview: { save() {} } },
    '../../../../packages/contracts/generated/getHookRuleCatalog': { getHookRuleCatalog: async () => ({}) },
    '../../../../packages/contracts/generated/listHookRules': { listHookRules: list },
    '../../../../packages/contracts/generated/getHookRule': { getHookRule: get },
  }, {
    globals: {
      document: { hidden: false },
      CSS: { escape: (id: string) => id },
      setInterval: (callback: () => void) => { poll = callback },
    },
  })
  const loading = view.load()
  const showing = view.loadShown()
  poll()
  expect(list).toHaveBeenCalledTimes(1)
  expect(get).toHaveBeenCalledTimes(1)
  summaries.resolve({ rules: [{ id: 'one' }] })
  await loading
  expect(view.rules.value).toEqual([{ id: 'one' }])
  poll()
  expect(list).toHaveBeenCalledTimes(2)
  expect(get).toHaveBeenCalledTimes(1)
  selected.resolve({ id: 'one' })
  await showing
  expect(view.shownRule.value).toEqual({ id: 'one' })
  poll()
  expect(get).toHaveBeenCalledTimes(2)
})

it('preserves a cleared hourly limit across builder switching and a pending save', async () => {
  const push = vi.fn()
  const created = Promise.withResolvers<unknown>()
  const catalog = { agents: [{ agentId: 'one' }], hooks: [], limits: { defaultLimits: { triggeringsPerHour: 10 } } }
  const editor = setupComponent('views/RuleEditor.vue', {
    'vue-router': { useRoute: () => ({ params: {}, query: {} }), useRouter: () => ({ push }) },
    '../rule-code': ruleCode,
    '../hook-rules': hookRules,
    '../page-previews': { rulePreview: { clear() {} } },
    '../discard-navigation': { useDiscardNavigation: () => ({}), guardEditorNavigation() {} },
    '../../../../packages/contracts/generated/getHookRuleCatalog': { getHookRuleCatalog: async () => catalog },
    '../../../../packages/contracts/generated/createHookRule': { createHookRule: () => created.promise },
  }, { globals: { crypto } })
  await editor.load()
  const clearLimit = () => editor.setLimit('triggeringsPerHour', { target: { value: '', valueAsNumber: Number.NaN } })
  clearLimit()
  editor.legacyBuilder()
  expect(editor.fields.value).not.toBeNull()
  expect(editor.dirty.value).toBe(true)

  editor.setLimit('triggeringsPerHour', { target: { value: '10', valueAsNumber: 10 } })
  const definition = ruleCode.handlerRequest(editor.fields.value, editor.code.value)
  editor.definition.value = definition
  const saving = editor.save()
  clearLimit()
  created.resolve({ id: 'new', allowed: { edit: true }, definition })
  await saving
  expect(push).not.toHaveBeenCalled()
  expect(editor.rule.value.id).toBe('new')
  expect(editor.dirty.value).toBe(true)
  expect(editor.unreadLimits.value.triggeringsPerHour).toBe('')
})
