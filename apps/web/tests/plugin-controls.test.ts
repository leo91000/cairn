import { expect, it, vi } from 'vitest'
import { setupComponent } from './setup-component'

it('ignores a failed program poll superseded by a successful action refresh', async () => {
  const poll = Promise.withResolvers<never>()
  const program = { name: 'cli' }
  const listPluginPrograms = vi.fn()
    .mockReturnValueOnce(poll.promise)
    .mockResolvedValueOnce({ programs: [program] })
    .mockRejectedValueOnce(new Error('Current failure'))
  const panel = setupComponent('components/PluginPrograms.vue', {
    '../../../../packages/contracts/generated/listPluginPrograms': { listPluginPrograms },
    '../../../../packages/contracts/generated/preparePluginProgram': { preparePluginProgram: vi.fn() },
    '../navigation-focus': { useBusyFocus() {} },
  }, { props: { plugin: 'test' }, globals: { setTimeout: vi.fn() } })

  const pending = panel.refresh()
  await panel.act(program, 'check')
  poll.reject(new Error('Stale failure'))
  await pending
  expect(panel.programs.value).toEqual([program])
  expect(panel.refreshError.value).toBe('')
  await panel.refresh()
  expect(panel.refreshError.value).toBe('Current failure')
})

it('moves up from an unselected project list to the last option and skips imported projects', () => {
  const picker = setupComponent('components/PluginProjectPicker.vue', {
    '../plugin-sources': { projectMatches: () => true },
  })
  picker.projects.value = [{ id: 'a' }, { id: 'b', imported: true }, { id: 'c' }, { id: 'd' }]
  const up = { key: 'ArrowUp', preventDefault() {} }
  picker.keydown(up)
  expect(picker.active.value).toBe(3)
  picker.keydown(up)
  expect(picker.active.value).toBe(2)
  picker.keydown(up)
  expect(picker.active.value).toBe(0)
})
