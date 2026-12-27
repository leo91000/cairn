import type { ChatDetail, ChatWakeup } from '../../../packages/contracts/chats'
import type { ChatGoal } from '../../../packages/contracts/generated/typescript/ChatGoal'
import type { ChatGoalAction } from '../../../packages/contracts/generated/typescript/ChatGoalAction'

/** The longest objective the server accepts. */
export const GOAL_CHARS = 4000

export type GoalCommand
  = | { kind: 'set', objective: string }
    | { kind: 'update', action: ChatGoalAction }

const actions = new Set<string>(['pause', 'resume', 'clear'])

/** Reads `/goal <objective>` or `/goal pause|resume|clear`; any other text is an ordinary message. */
export function goalCommand(text: string): GoalCommand | null {
  const command = text.trim()
  if (!/^\/goal(?:\s|$)/i.test(command))
    return null
  const objective = command.slice('/goal'.length).trim()
  const action = objective.toLowerCase()
  return actions.has(action)
    ? { kind: 'update', action: action as ChatGoalAction }
    : { kind: 'set', objective }
}

/** The text a returned message had when it was sent: one that set the goal gets its command back. */
export function commandText(text: string, goal: Pick<ChatGoal, 'objective'> | null | undefined) {
  const written = text.trim()
  return written && written === goal?.objective.trim() ? `/goal ${written}` : written
}

/** Why a goal command cannot be sent as it is. */
export function goalProblem(command: GoalCommand, hasGoal: boolean, plan: boolean) {
  if (command.kind === 'update')
    return hasGoal ? '' : 'This conversation has no goal. Set one with /goal followed by what to achieve.'
  if (!command.objective)
    return 'Describe what to achieve after /goal.'
  if ([...command.objective].length > GOAL_CHARS)
    return `Describe the goal in at most ${GOAL_CHARS} characters.`
  return plan ? 'Turn Plan off to set a goal.' : ''
}

/** Cairn starts the goal's next turn through a wakeup that is due at once: nobody waits for it. */
export const continuesGoal = (wakeup: Pick<ChatWakeup, 'id'> | null | undefined) => !!wakeup?.id?.startsWith('goal:')

export interface GoalView {
  label: string
  tone: 'accent' | 'muted' | 'warning' | 'success'
  /** What a person can do besides clearing it. */
  action: 'pause' | 'resume' | null
}

export function goalView(chat: Pick<ChatDetail, 'goal' | 'paused' | 'execution' | 'codingAgentSwitch'>): GoalView | null {
  const status = chat.goal?.status
  if (!status)
    return null
  if (status === 'completed')
    return { label: 'Goal complete', tone: 'success', action: null }
  if (status === 'blocked')
    return { label: 'Goal blocked', tone: 'warning', action: 'resume' }
  if (status === 'limited')
    return { label: 'Goal turn limit reached', tone: 'warning', action: 'resume' }
  // A stop, a failure, a plan turn or a paused queue holds an active goal until someone resumes it.
  const execution = chat.execution
  // A turn moving to another coding agent stops on the way: it goes on by itself.
  const stopped = !chat.codingAgentSwitch && ['failed', 'interrupted', 'cancelled'].includes(execution?.status ?? '')
  const turn = execution?.chatExecution
  const planned = execution?.status === 'succeeded' && !!(turn?.plan || (turn?.operation === 'compact' && turn.afterPlan))
  if (status === 'paused' || chat.paused || stopped || planned)
    return { label: 'Goal paused', tone: 'muted', action: 'resume' }
  return { label: 'Goal', tone: 'accent', action: 'pause' }
}
