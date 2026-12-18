import { expect, it, vi } from 'vitest'
import { enableChatPlan } from '../../tests/e2e/chat-plan-setup'

it('waits for successful chat Plan settings with a revision before writing', async () => {
  const api = vi.fn()
    .mockRejectedValueOnce(new Error('GET returned 503'))
    .mockResolvedValueOnce({ enabled: false })
    .mockResolvedValueOnce({ enabled: false, revision: 'current-policy' })
    .mockResolvedValueOnce({ enabled: true, revision: 'updated-policy' })

  await enableChatPlan(api)

  expect(api.mock.calls).toEqual([
    ['/api/settings/chat-plan'],
    ['/api/settings/chat-plan'],
    ['/api/settings/chat-plan'],
    ['/api/settings/chat-plan', 'PUT', { enabled: true, revision: 'current-policy' }],
  ])
})
