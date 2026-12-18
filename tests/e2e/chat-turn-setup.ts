import type { Workspace } from './fixtures'
import { randomUUID } from 'node:crypto'
import { expect } from '@playwright/test'

export async function sendMessageAndWaitForSuccess(workspace: Workspace, chatId: string, text: string) {
  const id = randomUUID()
  await workspace.api(`/api/chats/${chatId}/messages`, 'POST', { id, text })

  // The POST queues work. Give the worker its own budget and distinguish a
  // completed previous turn on the same execution from this message.
  await expect.poll(() => {
    const { execution } = workspace.service.chats.detail(chatId)
    return { status: execution?.status, messageId: execution?.chatExecution?.messageId }
  }, { timeout: 15000 }).toEqual({ status: 'succeeded', messageId: id })
}
