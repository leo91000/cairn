import type { SectionId } from './agent-access'

export const AGENT_SECTION_TITLES: Record<SectionId, string> = {
  identity: 'Instructions',
  model: 'Model',
  people: 'Who can use it',
  projects: 'Projects',
  skills: 'Skills',
  mcps: 'MCP & tools',
  plugins: 'Secrets & plugins',
  nodes: 'Machines',
  sandbox: 'Execution mode',
  powers: 'Elevated rights',
  advanced: 'Limits',
}

export type AgentTab = 'activity' | 'access' | 'settings'

/** Sections written directly on a tab; every other one opens from its card on the Access tab. */
const settingsSections: SectionId[] = ['identity', 'model', 'advanced']
export const inlineSections: SectionId[] = [...settingsSections, 'powers']

/** The tab a link opens: a section names its own, and links to a section keep working. */
export function agentTab(section: SectionId | undefined, tab: unknown): AgentTab {
  if (section)
    return settingsSections.includes(section) ? 'settings' : 'access'
  return tab === 'access' || tab === 'settings' ? tab : 'activity'
}

export function formatListNames(ids: string[], name: (id: string) => string, limit = 3) {
  const listed = ids.slice(0, limit).map(name)
  return ids.length > limit ? `${listed.join(', ')} +${ids.length - limit}` : listed.join(', ')
}
