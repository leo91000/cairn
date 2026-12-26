import {
  beforeEach,
  expect,
  it,
  vi,
} from 'vitest'
import { MAIN_AGENT_ID } from '../../../packages/contracts/constants'
import { state } from '../src/api'
import { filProject } from '../src/fil-view'
import {
  draftTarget,
  nextAgent,
  NO_PROJECT,
  plainDraft,
  shownProject,
} from '../src/new-conversation'
import {
  captureWorkspaceDraftScope,
  saveDraftTarget,
  saveWorkspaceDraft,
  workspaceDraftKey,
} from '../src/workspace-drafts'

function storage() {
  const entries = new Map<string, string>()
  return {
    get length() { return entries.size },
    getItem: (key: string) => entries.get(key) ?? null,
    key: (index: number) => [...entries.keys()][index] ?? null,
    removeItem: (key: string) => entries.delete(key),
    setItem: (key: string, value: string) => entries.set(key, value),
  }
}

const agent = (id: string, projects: string[] | null) => ({ id, name: id, access: { projects } })

beforeEach(() => {
  vi.stubGlobal('localStorage', storage())
  vi.stubGlobal('sessionStorage', storage())
  state.accountId = 'member'
  state.installationId = 'installation'
  state.installationSlug = ''
  state.usableAgents = ['writer', 'designer']
  state.agents = [agent(MAIN_AGENT_ID, null), agent('writer', ['api']), agent('designer', ['website'])] as never
  state.projects = [{ id: 'website', name: 'Website' }, { id: 'api', name: 'API' }] as never
  filProject.value = ''
})

it('opens with an agent of the shown project, or the one of a message not sent yet', () => {
  expect(nextAgent()).toBe('writer')
  filProject.value = 'website'
  expect(nextAgent()).toBe('designer')

  const scope = captureWorkspaceDraftScope('member', 'installation')
  const draft = workspaceDraftKey(scope, undefined, 'writer', '')
  saveWorkspaceDraft(draft, 'Check the invoices', 'false', { scope })
  expect(nextAgent()).toBe('writer')
  saveDraftTarget(draft, { agentId: 'designer', projectId: 'website' })
  filProject.value = ''
  expect(nextAgent()).toBe('designer')
  // Starting afresh from the composer that holds it empties it first.
  expect(nextAgent(draft)).toBe('writer')
})

it('opens on words left by a link that asked for no project, once nothing else is written', () => {
  const scope = captureWorkspaceDraftScope('member', 'installation')
  const own = { agentId: 'writer', projectId: '' }
  const aside = { agentId: 'writer', projectId: NO_PROJECT }
  const key = (target: typeof own) => workspaceDraftKey(scope, undefined, target.agentId, target.projectId)
  filProject.value = 'website'
  expect(plainDraft(scope, 'writer')).toEqual(own)

  saveWorkspaceDraft(key(aside), 'Create a rule', 'false', { scope })
  saveDraftTarget(key(aside), { agentId: 'writer', projectId: '' })
  expect(plainDraft(scope, 'writer')).toEqual(aside)
  expect(nextAgent()).toBe('writer')
  // Emptied on purpose, the composer starts from nothing.
  expect(nextAgent(key(aside))).toBe('designer')

  saveWorkspaceDraft(key(own), 'Check the invoices', 'false', { scope })
  expect(plainDraft(scope, 'writer')).toEqual(own)
})

it('forgets the agent of a message once it is deleted or out of reach', () => {
  saveDraftTarget('draft', { agentId: 'designer', projectId: 'website' })
  expect(draftTarget('draft', null)).toEqual({ agentId: 'designer', projectId: 'website' })
  expect(draftTarget('draft', ['writer'])).toBeUndefined()
  state.agents = state.agents.filter(item => item.id !== 'designer')
  expect(draftTarget('draft', null)).toBeUndefined()
})

it('shows every project again once the shown one is gone', () => {
  filProject.value = 'website'
  expect(shownProject.value?.name).toBe('Website')
  state.projects = state.projects.filter(project => project.id !== 'website')
  expect(shownProject.value).toBeUndefined()
  expect(nextAgent()).toBe('writer')
})
