import type { McpView } from '../../../packages/contracts/mcp'
import {
  beforeEach,
  expect,
  it,
  vi,
} from 'vitest'
import {
  captureMcpRemovals,
  refreshMcps,
  rememberMcpView,
  state,
} from '../src/api'

const { list } = vi.hoisted(() => ({ list: vi.fn() }))
vi.mock('../../../packages/contracts/generated/listMcps', () => ({ listMcps: list }))

beforeEach(() => {
  state.authenticated = false
  state.installationId = 'mcp-cache-fixture'
  state.accountId = 'mcp-owner'
  state.installationRole = 'owner'
  state.mcps = []
  state.authenticated = true
})

it('records a listed connection being removed while a create response is pending', async () => {
  const created = { id: 'mcp-fixture', revision: 1 } as McpView
  const wasRemoved = captureMcpRemovals()
  list.mockResolvedValueOnce({ mcps: [created] }).mockResolvedValueOnce({ mcps: [] })
  await refreshMcps()
  await refreshMcps()
  expect(wasRemoved(created.id)).toBe(true)
  expect(state.mcps).toEqual([])

  const subsequentRequest = captureMcpRemovals()
  expect(subsequentRequest(created.id)).toBe(false)
})

it('does not treat an omitted optimistic creation as an observed deletion', async () => {
  const created = { id: 'optimistic-fixture', revision: 1 } as McpView
  const wasRemoved = captureMcpRemovals()
  rememberMcpView(created, { allowInsert: true })
  list.mockResolvedValueOnce({ mcps: [] })
  await refreshMcps()
  expect(wasRemoved(created.id)).toBe(false)
  expect(rememberMcpView(created, { allowInsert: true })).toBe(created)
})
