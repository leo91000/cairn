import {
  afterEach,
  expect,
  it,
  vi,
} from 'vitest'
import { ref } from 'vue'

const request = vi.hoisted(() => vi.fn())
const ApiError = vi.hoisted(() => class extends Error {
  constructor(message: string, readonly status: number) { super(message) }
})
vi.mock('../src/api', () => ({ api: request, ApiError, state: { installationId: 'fixture-installation', csrf: 'csrf' } }))

afterEach(() => {
  request.mockReset()
  vi.unstubAllGlobals()
})

it('keeps a pending change and its refusal on the agent it was made for', async () => {
  vi.stubGlobal('fetch', async () => new Response(JSON.stringify({ members: [{ id: 'ada', email: 'ada@example.test', accessId: 'membership-ada' }] })))
  let refuse!: (cause: Error) => void
  request.mockImplementation((path: string, options?: RequestInit) => options?.method === 'PUT'
    ? new Promise((_, reject) => refuse = reject)
    : Promise.resolve({ accounts: [] }))
  const { useAgentPeople } = await import('../src/agent-people')
  const agent = ref<string | null>('reviewer')
  const people = useAgentPeople(agent)
  await people.load()

  const change = people.setAccess('ada', true)
  expect(people.saving.value).toEqual(['ada'])
  agent.value = 'writer'
  await people.load()
  expect(people.saving.value).toEqual([])

  refuse(new Error('Access could not be changed.'))
  await change
  expect(people.failure.value).toBeNull()
  agent.value = 'reviewer'
  expect(people.saving.value).toEqual([])
})

it.each([
  [404, 'Not found'],
  [404, 'Agent not found'],
  [503, 'Beacon unavailable'],
])('reports unavailable account access (%s) and offers no grants', async (status, message) => {
  vi.stubGlobal('fetch', async () => new Response(JSON.stringify({ members: [{ id: 'ada', email: 'ada@example.test', accessId: 'membership-ada' }] })))
  request.mockRejectedValue(new ApiError(message, status))
  const { useAgentPeople } = await import('../src/agent-people')
  const people = useAgentPeople(ref<string | null>('reviewer'))
  await people.load()
  expect(people.loaded.value).toBe(false)
  expect(people.error.value).toBe(message)
  expect(people.rows.value).toEqual([])
})

it('lists pending invitations apart from the members who may get access', async () => {
  vi.stubGlobal('fetch', async () => new Response(JSON.stringify({
    members: [{ id: 'ada', email: 'ada@example.test', accessId: 'membership-ada' }],
    invitations: [{ id: 'invite-bo', email: 'bo@example.test' }],
  })))
  request.mockResolvedValue({ accounts: [{ accountId: 'ada', accessId: 'membership-ada', grantedAt: 0n }] })
  const { useAgentPeople } = await import('../src/agent-people')
  const people = useAgentPeople(ref<string | null>('reviewer'))
  await people.load()
  expect(people.rows.value.map(row => row.accountId)).toEqual(['ada'])
  expect(people.invited.value).toEqual([{ id: 'invite-bo', email: 'bo@example.test' }])
})
