import { expect, it, vi } from 'vitest'
import { effectScope } from 'vue'
import { editorUpdateGuard, useDiscardNavigation } from '../src/discard-navigation'

it('guards an editor item change while allowing section changes on the same item', async () => {
  const confirm = vi.fn(async () => false)
  const guard = editorUpdateGuard(confirm, ['id', 'provider'])

  expect(guard({ id: 'a', provider: 'codex' }, { id: 'a', provider: 'codex' })).toBe(true)
  expect(confirm).not.toHaveBeenCalled()
  await expect(guard({ id: 'a', provider: 'claude' }, { id: 'a', provider: 'codex' })).resolves.toBe(false)
  await expect(guard({ id: 'b', provider: 'codex' }, { id: 'a', provider: 'codex' })).resolves.toBe(false)
  expect(confirm).toHaveBeenCalledTimes(2)
})

it.each([false, true])('settles the original navigation with discard=%s only after the prompt is answered', async (discard) => {
  const scope = effectScope()
  const { pendingLeave, confirmLeave, resolveLeave } = scope.run(useDiscardNavigation)!
  try {
    const navigation = confirmLeave()
    expect(await Promise.race([navigation, Promise.resolve('pending')])).toBe('pending')
    expect(pendingLeave.value).toBeTypeOf('function')

    resolveLeave(discard)
    expect(pendingLeave.value).toBeNull()
    await expect(navigation).resolves.toBe(discard)
  }
  finally {
    scope.stop()
  }
})

it('aborts a superseded navigation and releases the pending navigation when the editor unmounts', async () => {
  const scope = effectScope()
  const { pendingLeave, confirmLeave } = scope.run(useDiscardNavigation)!
  const first = confirmLeave()
  const latest = confirmLeave()
  scope.stop()

  await expect(first).resolves.toBe(false)
  await expect(latest).resolves.toBe(false)
  expect(pendingLeave.value).toBeNull()
})
