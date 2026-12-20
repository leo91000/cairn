import type { Page } from '@playwright/test'
import { randomUUID } from 'node:crypto'
import {
  signIn as authenticateWorkspace,
  expect,
  isolatedWorkspaceTest as test,
  workspacePath,
} from './fixtures'

const block = {
  version: 1,
  id: 'estimate',
  summary: 'What if?',
  nodes: [
    { kind: 'toggle', id: 'fast', label: 'Parallel' },
    {
      kind: 'bar',
      id: 'duration',
      label: 'Duration',
      value: ['if', ['get', 'fast'], 10, 18],
      max: 18,
      unit: 'min',
    },
  ],
}

async function openWorkspace(page: Page) {
  const reply = page.getByRole('region', { name: 'Interactive reply' })
  const toggle = reply.getByRole('button', { name: 'Workspace', exact: true })
  await toggle.click()
  await expect(toggle).toHaveAttribute('aria-expanded', 'true')
  const panel = reply.getByRole('region', { name: 'Workspace' })
  await expect(panel).toHaveAttribute('aria-busy', 'false')
  await expect(panel).toHaveCSS('border-radius', await reply.evaluate(el => getComputedStyle(el).borderRadius))
  await expect(panel.getByRole('button', { name: 'My view', exact: true })).toBeVisible()
  return { reply, panel }
}

test('interactive workspace saves a private view, restores it after reload and discusses a redacted excerpt', async ({ page, workspace }) => {
  const chat = await workspace.api('/api/chats', 'POST', {})
  await workspace.api(`/api/chats/${chat.id}/messages`, 'POST', { id: randomUUID(), text: 'Estimate time.' })
  await expect.poll(() => workspace.service.chats.detail(chat.id).execution?.status).toBe('succeeded')
  const text = ['Estimated minutes', '```cairn-ui', JSON.stringify(block), '```'].join('\n')
  workspace.service.store.event(chat.id, 'item.completed', text, { item: { id: 'estimate', type: 'agent_message', text } })
  await page.goto(workspacePath(`/chats/${chat.id}`))
  await authenticateWorkspace(page)

  const { reply, panel } = await openWorkspace(page)
  await reply.getByRole('switch', { name: 'Parallel' }).check()
  await expect(panel).toContainText('Unsaved changes')
  await panel.getByRole('textbox', { name: 'Private draft' }).fill('Parallel saves eight minutes')
  await panel.getByRole('button', { name: 'Pin when saved' }).click()
  // Saved from the keyboard: the busy buttons stay focusable, so focus never drops to the page.
  await panel.getByRole('button', { name: 'Save privately' }).focus()
  await page.keyboard.press('Enter')
  await expect(panel).toContainText('Saved')
  await expect(panel).toHaveAttribute('aria-busy', 'false')
  expect(await panel.evaluate(element => element.contains(document.activeElement))).toBe(true)
  // The outcome is announced once through the panel's always-mounted polite live region.
  await expect(panel.locator('[data-workspace-announce="polite"]')).toHaveText('Saved')
  await expect(panel.locator('[data-workspace-announce="assertive"]')).toBeEmpty()
  await expect(panel).toContainText('No local changes')
  await expect(panel).toContainText('★')

  // Local edits reset on reload. The saved view comes back from the installation.
  await page.reload()
  const restored = await openWorkspace(page)
  await expect(restored.reply.getByRole('switch', { name: 'Parallel' })).not.toBeChecked()
  await expect(restored.panel.getByRole('textbox', { name: 'Private draft' })).toHaveValue('Parallel saves eight minutes')
  await restored.panel.getByRole('button', { name: 'Restore compatible edits' }).click()
  await expect(restored.reply.getByRole('switch', { name: 'Parallel' })).toBeChecked()
  await expect(restored.reply).toContainText('10 min')

  // Publish only the written excerpt, then comment on it after Cairn's review step.
  await restored.panel.getByRole('button', { name: 'Discussion', exact: true }).click()
  await restored.panel.getByRole('textbox', { name: 'Shared text only' }).fill('Parallel build is faster')
  await restored.panel.getByRole('textbox', { name: 'Public reference · row, point or range' }).fill('Duration')
  await restored.panel.getByRole('button', { name: 'Preview publication' }).click()
  await expect(restored.panel).toContainText('All authorized readers of this chat')
  await expect(restored.panel).not.toContainText('Parallel saves eight minutes')
  await restored.panel.getByRole('button', { name: 'Confirm', exact: true }).click()
  await expect(restored.panel).toContainText('Parallel build is faster')

  await restored.panel.getByRole('textbox', { name: 'Comment or decision' }).fill('Agreed, ship the parallel plan')
  await restored.panel.getByRole('button', { name: 'Review comment' }).click()
  await restored.panel.getByRole('button', { name: 'Confirm', exact: true }).click()
  await expect(restored.panel).toContainText('Recorded')
  await expect(restored.panel).toContainText('Agreed, ship the parallel plan')
  await expect(restored.panel.getByRole('button', { name: 'Resolve comment' })).toBeVisible()

  // A deep link opens the block's workspace directly.
  await page.goto(workspacePath(`/chats/${chat.id}?block=estimate`))
  await expect(page.getByRole('region', { name: 'Workspace' })).toBeVisible()
})

test('interactive workspace stays usable at phone width', async ({ page, workspace }) => {
  await page.setViewportSize({ width: 320, height: 640 })
  const chat = await workspace.api('/api/chats', 'POST', {})
  await workspace.api(`/api/chats/${chat.id}/messages`, 'POST', { id: randomUUID(), text: 'Estimate time.' })
  await expect.poll(() => workspace.service.chats.detail(chat.id).execution?.status).toBe('succeeded')
  const text = ['```cairn-ui', JSON.stringify(block), '```'].join('\n')
  workspace.service.store.event(chat.id, 'item.completed', text, { item: { id: 'estimate', type: 'agent_message', text } })
  await page.goto(workspacePath(`/chats/${chat.id}`))
  await authenticateWorkspace(page)
  const { panel } = await openWorkspace(page)
  const overflow = await panel.evaluate(element => element.scrollWidth - element.clientWidth)
  expect(overflow).toBeLessThanOrEqual(1)
})
