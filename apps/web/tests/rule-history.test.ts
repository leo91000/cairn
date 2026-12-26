import { expect, it, vi } from 'vitest'
import * as vue from 'vue'
import { setupComponent } from './setup-component'

async function openHistory() {
  const setInterval = vi.fn((_callback: () => void) => 1)
  const older = Promise.withResolvers<unknown>()
  const list = vi.fn(async (_api, input) => input.cursor
    ? older.promise
    : {
        triggerings: [{ id: 'newer' }],
        withoutEffect: 0,
        nextCursor: 'older',
      })
  const get = vi.fn()
  const history = setupComponent('components/RuleHistory.vue', {
    'vue': { ...vue, onMounted: (callback: () => void) => callback(), onBeforeUnmount() {} },
    '../../../../packages/contracts/generated/listHookRuleTriggerings': { listHookRuleTriggerings: list },
    '../../../../packages/contracts/generated/getHookRuleTriggering': { getHookRuleTriggering: get },
  }, {
    props: { ruleId: 'rule' },
    globals: {
      document: { hidden: false },
      setInterval,
    },
  })
  await vi.waitFor(() => expect(history.next.value).toBe('older'))
  expect(setInterval).toHaveBeenCalledOnce()
  const [poll] = setInterval.mock.calls[0]
  return {
    history,
    poll,
    list,
    get,
    older,
  }
}

it('keeps an older history page when the poll fires before its response arrives', async () => {
  const {
    history,
    poll,
    list,
    older,
  } = await openHistory()
  const request = history.load(true)
  poll()
  expect(list).toHaveBeenCalledTimes(2)
  older.resolve({ triggerings: [{ id: 'older' }], withoutEffect: 0, nextCursor: null })
  await request
  expect(history.triggerings.value.map((entry: any) => entry.id)).toEqual(['newer', 'older'])
})

it('recovers a failed detail on the next poll while the row stays open', async () => {
  const { history, poll, get } = await openHistory()
  const detail = { id: 'newer', status: 'completed' }
  get.mockRejectedValueOnce(new Error('Unavailable')).mockResolvedValueOnce(detail)
  await history.toggle(detail)
  expect(history.detailError.value).toBe('Unavailable')
  poll()
  poll()
  expect(get).toHaveBeenCalledTimes(2)
  await vi.waitFor(() => expect(history.detail.value).toEqual(detail))
  expect(history.detailError.value).toBe('')
  poll()
  expect(get).toHaveBeenCalledTimes(2)
})
