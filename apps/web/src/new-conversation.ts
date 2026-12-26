import type { UsableAgents } from './agent-use'
import type { DraftTarget } from './workspace-drafts'
import { computed } from 'vue'
import {
  agentForProject,
  canUseAgent,
  defaultAgent,
  worksIn,
} from './agent-use'
import { canStartChatAs, state } from './api'
import { filProject } from './fil-view'
import {
  captureWorkspaceDraftScope,
  readDraftTarget,
  readWorkspaceDraft,
  workspaceDraftKey,
} from './workspace-drafts'

/** The project the Fil shows alone, while it exists. New conversations start in it. */
export const shownProject = computed(() => state.projects.find(project => project.id === filProject.value))

/** Who new work goes to when nothing else says so: an agent that may work in the shown project. */
export function proposedAgent(usable: UsableAgents) {
  return shownProject.value ? agentForProject(usable, state.agents, shownProject.value.id) : defaultAgent(usable, state.agents)
}

/** Whether the person can start a conversation in this project, with one of its agents. */
export function projectOpen(id: string) {
  return state.projects.some(project => project.id === id)
    && state.agents.some(agent => worksIn(agent, id) && canStartChatAs(agent.id))
}

/** Where the message kept under `draft` was going, while that agent can still receive it. */
export function draftTarget(draft: string, usable: UsableAgents) {
  const target = readDraftTarget(draft)
  const known = !state.agents.length || state.agents.some(agent => agent.id === target?.agentId)
  return target && known && canUseAgent(usable, target.agentId) ? target : undefined
}

/** In place of a project, for the draft of a link that asks for none at all. */
export const NO_PROJECT = '-'

type DraftScope = ReturnType<typeof captureWorkspaceDraftScope>

function written(scope: DraftScope, target: DraftTarget) {
  return !!readWorkspaceDraft(workspaceDraftKey(scope, undefined, target.agentId, target.projectId)).text?.trim()
}

/** What a plain new conversation is written under: its own draft, else words left by a link that asked for no project. */
export function plainDraft(scope: DraftScope, agentId: string): DraftTarget {
  const own = { agentId, projectId: '' }
  const aside = { agentId, projectId: NO_PROJECT }
  return !written(scope, own) && written(scope, aside) ? aside : own
}

/**
 * The agent a new conversation opens with: the one of a message not sent yet, else the proposed one.
 * `emptied` is the draft that starting it empties first.
 */
export function nextAgent(emptied?: string) {
  const usual = defaultAgent(state.usableAgents, state.agents)
  const scope = captureWorkspaceDraftScope(state.accountId, state.installationId, state.installationSlug)
  const target = emptied ? { agentId: usual, projectId: '' } : plainDraft(scope, usual)
  const draft = workspaceDraftKey(scope, undefined, target.agentId, target.projectId)
  if (draft === emptied || !written(scope, target))
    return proposedAgent(state.usableAgents)
  return draftTarget(draft, state.usableAgents)?.agentId ?? usual
}
