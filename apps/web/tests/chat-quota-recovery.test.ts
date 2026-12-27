import type { CodingAgentOptions } from '../../../packages/contracts/generated/typescript/CodingAgentOptions'
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  it,
  vi,
} from 'vitest'
import * as vue from 'vue'
import * as accounts from '../../../packages/contracts/accounts'
import { setupComponent } from './setup-component'

const quota = {
  provider: 'Claude Code',
  message: '',
  spend: false,
  reset: null,
  automatic: true,
}

/** Follows a switch to Codex until the conversation runs there. */
async function followSwitch(automatic?: boolean) {
  const moving = { provider: 'codex', error: null, ...automatic && { automatic } } as const
  const answers: CodingAgentOptions[] = [
    { provider: 'claude', choices: [], switching: moving },
    { provider: 'codex', choices: [] },
  ] as unknown as CodingAgentOptions[]
  const emit = vi.fn()
  const scope = vue.effectScope()
  const setup = scope.run(() => setupComponent('components/ChatQuotaRecovery.vue', {
    'vue': { ...vue, onBeforeUnmount() {} },
    '../../../../packages/contracts/accounts': accounts,
    '../../../../packages/contracts/generated/getChatCodingAgentOptions': {
      getChatCodingAgentOptions: async () => answers.shift(),
    },
  }, {
    props: vue.reactive({
      chatId: 'chat',
      quota: null,
      progress: moving,
      canManage: false,
    }),
    emit,
    globals: { AbortController, clearTimeout, setTimeout },
  }))
  await vi.advanceTimersByTimeAsync(0)
  const during = setup.automaticSwitch.value
  await vi.advanceTimersByTimeAsync(1000)
  scope.stop()
  expect(answers).toEqual([])
  return { during, emit }
}

function card(props: Record<string, unknown>) {
  const setup = setupComponent('components/ChatQuotaCard.vue', {}, { props: { quota, canManage: false, ...props } })
  return { name: setup.name.value, title: setup.switchTitle.value }
}

describe('a conversation changing coding agent', () => {
  beforeEach(() => void vi.useFakeTimers())
  afterEach(() => void vi.useRealTimers())

  it('takes the next message along only when a person asked for the switch', async () => {
    const asked = await followSwitch()
    expect(asked.during).toBe(false)
    expect(asked.emit).toHaveBeenCalledExactlyOnceWith('switched', 'codex')

    const moved = await followSwitch(true)
    expect(moved.during).toBe(true)
    expect(moved.emit).not.toHaveBeenCalled()
  })

  it('names the fallback rather than a quota when Cairn moves the turn', () => {
    expect(card({})).toEqual({ name: 'Coding agent quota reached', title: undefined })
    expect(card({ switching: 'Codex' })).toEqual({ name: 'Coding agent quota reached', title: 'Switching to Codex…' })
    expect(card({ switching: 'Codex', automaticSwitch: true })).toEqual({
      name: 'Switching to the fallback model',
      title: 'Switching to the fallback model…',
    })
  })
})
