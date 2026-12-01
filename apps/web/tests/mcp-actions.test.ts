import type { McpView } from '../../../packages/contracts/mcp'
import {
  beforeEach,
  expect,
  it,
  vi,
} from 'vitest'
import { state } from '../src/api'
import { signIn } from '../src/mcp-actions'

const {
  request,
  redirect,
  refresh,
  fence,
} = vi.hoisted(() => ({
  request: vi.fn(),
  redirect: vi.fn(),
  refresh: vi.fn(async () => {}),
  fence: vi.fn(),
}))

vi.mock('../src/api', async () => {
  const { reactive } = await import('vue')
  return {
    api: request,
    ApiError: class extends Error {},
    state: reactive({
      installationId: 'fixture-installation',
      accountId: 'fixture-owner',
      installationRole: 'owner',
      authenticated: true,
    }),
    redirect,
    refreshMcps: refresh,
    fenceMcpRefresh: fence,
    notify: vi.fn(),
    rememberMcpView: vi.fn(),
  }
})

function connection(revision: number) {
  return { id: 'mcp-fixture', revision, state: 'connected' } as McpView
}

beforeEach(() => {
  vi.clearAllMocks()
  state.mcps = [connection(1)]
})

it.each([
  { change: 'a newer saved revision', items: [connection(3)] },
  { change: 'a deletion', items: [] },
])('never starts OAuth after observing $change and then an older list', async ({ items }) => {
  const reply = Promise.withResolvers<{ url: string }>()
  request.mockReturnValueOnce(reply.promise)
  const attempt = signIn('mcp-fixture', 2, () => true)
  state.mcps = items
  state.mcps = [connection(1)]
  reply.resolve({ url: 'https://provider.example.test/consent' })

  expect(await attempt).toBe(false)
  expect(redirect).not.toHaveBeenCalled()
  expect(fence).not.toHaveBeenCalled()
  expect(refresh).toHaveBeenCalledOnce()
  expect(state.mcps[0]?.state).toBe('connected')
})
