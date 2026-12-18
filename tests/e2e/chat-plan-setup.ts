import type { ChatPlanSettings } from '../../packages/contracts/generated/typescript/ChatPlanSettings'
import { expect } from '@playwright/test'

export async function enableChatPlan(api: (route: string, method?: string, body?: unknown) => Promise<unknown>) {
  const path = '/api/settings/chat-plan'
  let revision = ''
  await expect(async () => {
    const settings = await api(path) as Partial<ChatPlanSettings> | null
    expect(typeof settings?.enabled).toBe('boolean')
    expect(settings?.revision).toMatch(/^.{1,200}$/)
    revision = settings?.revision ?? ''
  }).toPass({ timeout: 20000 })

  await api(path, 'PUT', { enabled: true, revision })
}
