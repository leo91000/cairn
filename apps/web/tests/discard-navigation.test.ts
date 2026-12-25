import {
  afterEach,
  expect,
  it,
  vi,
} from 'vitest'
import { effectScope } from 'vue'

type Guard = (to: Record<string, unknown>, from: Record<string, unknown>) => unknown

type AfterHook = (to: Record<string, unknown>, from: Record<string, unknown>, failure?: unknown) => void

const routerMocks = {
  router: undefined as {
    afterEach: (hook: AfterHook) => () => void
    go: ReturnType<typeof vi.fn>
    push: ReturnType<typeof vi.fn>
    resolve: (route: { fullPath: string }) => { href: string }
  } | undefined,
  leaveGuards: [] as Guard[],
  updateGuards: [] as Guard[],
}

vi.mock('vue-router', () => ({
  useRouter: () => routerMocks.router,
  onBeforeRouteLeave: (guard: Guard) => {
    routerMocks.leaveGuards.push(guard)
  },
  onBeforeRouteUpdate: (guard: Guard) => {
    routerMocks.updateGuards.push(guard)
  },
}))

const { editorUpdateGuard, guardEditorNavigation, useDiscardNavigation } = await import('../src/discard-navigation')

afterEach(() => {
  routerMocks.router = undefined
  routerMocks.leaveGuards = []
  routerMocks.updateGuards = []
  vi.unstubAllGlobals()
})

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

it('invalidates a pending popstate confirmation when the editor moves to another history position', async () => {
  const afterHooks = new Set<AfterHook>()
  const state = { position: 3 }
  const location = { pathname: '/agents/a', search: '?section=identity', hash: '' }
  vi.stubGlobal('window', {
    addEventListener: vi.fn(),
    removeEventListener: vi.fn(),
    location,
    history: {
      get state() { return state },
    },
  })
  const go = vi.fn()
  const push = vi.fn(async () => {})
  routerMocks.router = {
    afterEach: (hook: AfterHook) => {
      afterHooks.add(hook)
      return () => afterHooks.delete(hook)
    },
    go,
    push,
    resolve: ({ fullPath }: { fullPath: string }) => ({ href: fullPath }),
  }

  let resolvePrompt: ((discard: boolean) => void) | undefined
  const confirm = vi.fn(() => new Promise<boolean>((resolve) => {
    resolvePrompt = resolve
  }))
  const scope = effectScope()
  scope.run(() => guardEditorNavigation(() => true, confirm, 'id'))
  try {
    const leaveGuard = routerMocks.leaveGuards[0]!
    const updateGuard = routerMocks.updateGuards[0]!

    // Jump back two entries from Agent Identity (pos 3) to Agents list (pos 1): aborts synchronously.
    state.position = 1
    location.pathname = '/agents'
    location.search = ''
    expect(leaveGuard({ fullPath: '/agents', params: {} }, { fullPath: '/agents/a?section=identity', params: { id: 'a' } })).toBe(false)
    expect(confirm).toHaveBeenCalledTimes(1)

    // Vue Router restores pos 3, then the user navigates back 1 to Overview (pos 2) on the same agent.
    state.position = 2
    location.pathname = '/agents/a'
    location.search = ''
    expect(updateGuard({ fullPath: '/agents/a', params: { id: 'a' } }, { fullPath: '/agents/a?section=identity', params: { id: 'a' } })).toBe(true)
    for (const hook of afterHooks)
      hook({ fullPath: '/agents/a' }, { fullPath: '/agents/a?section=identity' })

    // Resolving the stale prompt from pos 3 must not replay -2 from pos 2 or arm bypass.
    resolvePrompt?.(true)
    await Promise.resolve()
    expect(go).not.toHaveBeenCalled()
    expect(push).not.toHaveBeenCalled()

    // A subsequent Back to /agents (pos 1) must still prompt instead of bypassing.
    state.position = 1
    location.pathname = '/agents'
    expect(leaveGuard({ fullPath: '/agents', params: {} }, { fullPath: '/agents/a', params: { id: 'a' } })).toBe(false)
    expect(confirm).toHaveBeenCalledTimes(2)
  }
  finally {
    scope.stop()
  }
})

it('warns before the tab closes only while the editor has unsaved changes', () => {
  const events = Object.assign(new EventTarget(), { history: { state: null } })
  vi.stubGlobal('window', events)
  let unsaved = false
  const closing = () => {
    const event = new Event('beforeunload', { cancelable: true })
    events.dispatchEvent(event)
    return event.defaultPrevented
  }

  const scope = effectScope()
  scope.run(() => guardEditorNavigation(() => unsaved, async () => false, 'id'))
  expect(closing()).toBe(false)
  unsaved = true
  expect(closing()).toBe(true)
  scope.stop()
  expect(closing()).toBe(false)
})
