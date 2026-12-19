import type { Chat } from '../../../packages/contracts/chats'
import { expect, it } from 'vitest'
import { replyDestination, replyRoute } from '../src/reply-decision'

it('shows a provider switch and queueing without retargeting a durable question', () => {
  const running = {
    title: 'Build',
    agentName: 'Test',
    provider: 'codex',
    execution: { status: 'running' },
  } as Chat
  expect(replyRoute(running, false, true)).toContain('Steers')
  expect(replyDestination(running, 'claude')).toBe('Build · Test · claude')
  expect(replyRoute(running, false, false)).toContain('Queues')
  expect(replyDestination(running)).toBe('Build · Test · codex')
})
