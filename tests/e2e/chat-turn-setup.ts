import type { ChatDetail } from '../../packages/contracts/chats'
import type { Workspace } from './fixtures'
import { randomUUID } from 'node:crypto'
import { expect, test } from '@playwright/test'

export async function sendMessageAndWaitForSuccess(workspace: Workspace, chatId: string, text: string) {
  const id = randomUUID()
  await workspace.api(`/api/chats/${chatId}/messages`, 'POST', { id, text })

  // Poll the running installation without starting a native fixture process
  // per read. Playwright clips this wait to the time left in the journey.
  await expect.poll(async () => {
    const { execution }: ChatDetail = await workspace.api(`/api/chats/${chatId}`)
    const messageId = execution?.chatExecution?.messageId
    const status = execution?.status

    // A previous turn can still be visible while the new message is queued.
    if (messageId === id && (status === 'failed' || status === 'cancelled' || status === 'interrupted'))
      throw new Error(`Chat setup message ${id} ${status}`)

    return { status, messageId }
  }, { timeout: test.info().timeout }).toEqual({ status: 'succeeded', messageId: id })
}
