import { expect, it } from 'vitest'
import { MAIN_AGENT_ID } from '../../../packages/contracts/constants'
import {
  accessRows,
  accessSummary,
  agentForProject,
  canDirectChat,
  canUseAgent,
  chatAccessList,
  defaultAgent,
  readOnlyNotice,
  withAccess,
} from '../src/agent-use'

const reviewer = '00000000-0000-4000-8000-000000000002'
const writer = '00000000-0000-4000-8000-000000000003'

it('lets the owner use every agent and members only theirs', () => {
  expect(canUseAgent(null, reviewer)).toBe(true)
  expect(canUseAgent([reviewer], reviewer)).toBe(true)
  expect(canUseAgent([reviewer], writer)).toBe(false)
  expect(canUseAgent([], undefined)).toBe(false)
})

it('directs a delegated task through its requesting conversation while it exists', () => {
  const requesting = { id: 'requesting', agentId: reviewer }
  const delegated = { agentId: writer, requestedBy: { runId: 'run', chatId: 'requesting', requestId: null } }
  expect(canDirectChat([reviewer], delegated, [requesting])).toBe(true)
  expect(canDirectChat([reviewer], delegated, [])).toBe(false)
  expect(canDirectChat([writer], delegated, [])).toBe(true)
  expect(canDirectChat([], { agentId: writer, requestedBy: null }, [requesting])).toBe(false)
})

it('directs a delegated opening through its current requester before the list arrives', () => {
  const delegated = { agentId: writer, requestedBy: { chatId: 'parent', requestId: null } }
  const saved = [{ id: 'parent', agentId: reviewer, agentName: 'Reviewer' }]
  const current = chatAccessList([], 'parent', { listPending: true, requesterAgentId: reviewer })
  expect(canDirectChat([reviewer], delegated, current)).toBe(true)
  expect(canDirectChat([], delegated, current)).toBe(false)
  const removed = chatAccessList(saved, undefined, { listPending: true })
  expect(canDirectChat([reviewer], delegated, removed)).toBe(false)
  expect(chatAccessList(saved, 'parent', {})).toBe(saved)
})

it('starts new conversations on Main only when it is usable', () => {
  const agents = [{ id: MAIN_AGENT_ID }, { id: reviewer }, { id: writer }]
  expect(defaultAgent(null, agents)).toBe(MAIN_AGENT_ID)
  expect(defaultAgent([writer], agents)).toBe(writer)
  expect(defaultAgent([], agents)).toBe('')
})

it('lists every member once and keeps entries of former members removable', () => {
  const rows = accessRows([
    { id: 'a', email: 'ada@example.com', accessId: 'membership-a' },
    { id: 'b', email: 'bo@example.com', accessId: 'membership-b' },
  ], [
    { accountId: 'b', accessId: 'membership-b', grantedAt: 0n },
    { accountId: 'gone', accessId: 'former-membership', grantedAt: 1n },
  ])
  expect(rows).toEqual([
    {
      accountId: 'a',
      email: 'ada@example.com',
      known: true,
      allowed: false,
    },
    {
      accountId: 'b',
      email: 'bo@example.com',
      known: true,
      allowed: true,
    },
    {
      accountId: 'gone',
      email: 'Former member',
      known: false,
      allowed: true,
    },
  ])
  expect(accessSummary(0)).toEqual({ short: 'Only you', long: 'Only you' })
  expect(accessSummary(1)).toEqual({ short: 'You + 1', long: 'You and 1 member' })
  expect(accessSummary(2)).toEqual({ short: 'You + 2', long: 'You and 2 members' })
})

it('does not show an old membership grant as access for a re-invited account', () => {
  const rows = accessRows(
    [{ id: 'ada', email: 'ada@example.com', accessId: 'new-membership' }],
    [{ accountId: 'ada', accessId: 'old-membership', grantedAt: 0n }],
  )
  expect(rows).toEqual([{
    accountId: 'ada',
    email: 'ada@example.com',
    known: true,
    allowed: false,
  }])
})

it('applies only the changed member when responses arrive out of order', () => {
  // Two quick grants: the first response, listing only its own member, arrives last.
  const first = { accountId: 'a', accessId: 'membership-a', grantedAt: 0n }
  const second = { accountId: 'b', accessId: 'membership-b', grantedAt: 0n }
  const afterSecond = withAccess([], 'b', [first, second])
  expect(withAccess(afterSecond, 'a', [first])).toEqual([second, first])
  expect(withAccess([first, second], 'a', [second])).toEqual([second])
  expect(withAccess([first], 'a', [first])).toEqual([first])
})

it('proposes the default agent in a project, else the first one that may work there', () => {
  const everywhere = { access: { projects: null } }
  const agents = [
    { id: MAIN_AGENT_ID, access: { projects: ['cairn'] } },
    { id: 'designer', access: { projects: ['website'] } },
    { id: 'ops', ...everywhere },
  ]
  expect(agentForProject(null, agents, 'cairn')).toBe(MAIN_AGENT_ID)
  expect(agentForProject(null, agents, 'website')).toBe('designer')
  // A member only gets an agent they may use.
  expect(agentForProject(['ops'], agents, 'website')).toBe('ops')
  // Nobody may work there: the usual agent stays proposed.
  expect(agentForProject(null, agents.slice(0, 2), 'elsewhere')).toBe(MAIN_AGENT_ID)
})

it('names the requesting conversation\'s agent in a delegated task\'s read-only notice while it exists', () => {
  const delegated = { agentName: 'Writer', requestedBy: { runId: 'run', chatId: 'requesting', requestId: null } }
  expect(readOnlyNotice(delegated, [{ id: 'requesting', agentName: 'Reviewer' }])).toBe(
    'Only people with access to Writer or to Reviewer can continue it or answer its questions, and only people with access to Writer can delete it. You can still pause or stop its work. Ask the installation owner for access.',
  )
  // Without a requesting conversation, one agent decides everything: it is named once.
  expect(readOnlyNotice(delegated, [])).toBe(
    'Only people with access to Writer can continue it, answer its questions or delete it. You can still pause or stop its work. Ask the installation owner for access.',
  )
  expect(readOnlyNotice({ agentName: '', requestedBy: null }, [])).toMatch(/^Only people with access to its agent can/)
})
