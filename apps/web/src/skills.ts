import type { Skill } from '../../../packages/contracts/contracts'
import type { Agent } from '../../../packages/contracts/generated/typescript/Agent'

type SkillKey = Pick<Skill, 'scope' | 'name'>

export const skillKey = (skill: SkillKey) => `${skill.scope}/${skill.name}`

export const skillPath = (skill: SkillKey) => `/skills/${encodeURIComponent(skill.scope)}/${encodeURIComponent(skill.name)}`

/** Where a skill can be used, as people say it. */
export function skillPlace(scope: string, projects: readonly { id: string, name: string }[]) {
  if (scope === 'global')
    return 'Everywhere'
  const project = projects.find(item => item.id === scope)
  return project ? `${project.name} only` : 'One project only'
}

/** What stands in the list for the skills of a project whose repository cannot be read. */
export const standsForProject = (skill: Skill) => !skill.valid && skill.path === `repository:${skill.scope}/`

export const skillTitle = (skill: Skill) => standsForProject(skill) ? 'Skills that cannot be read' : skill.name

export interface SkillGroup {
  scope: string
  title: string
  skills: Skill[]
}

/** The skills usable everywhere, then those of each project, by name. */
export function skillGroups(skills: readonly Skill[], projects: readonly { id: string, name: string }[], query = ''): SkillGroup[] {
  const words = query.trim().toLowerCase()
  const groups = new Map<string, SkillGroup>()
  for (const skill of skills) {
    const title = skillPlace(skill.scope, projects)
    if (words && !`${skillTitle(skill)} ${skill.description} ${skill.source?.label ?? ''} ${title}`.toLowerCase().includes(words))
      continue
    const group = groups.get(skill.scope) ?? { scope: skill.scope, title, skills: [] }
    group.skills.push(skill)
    groups.set(skill.scope, group)
  }

  return [...groups.values()]
    .map(group => ({ ...group, skills: group.skills.sort((a, b) => a.name.localeCompare(b.name)) }))
    .sort((a, b) => Number(b.scope === 'global') - Number(a.scope === 'global') || a.title.localeCompare(b.title) || a.scope.localeCompare(b.scope))
}

/** The agents that receive a skill: it is granted on each agent's page, and a project's skill follows the project. */
export function agentsWithSkill(agents: readonly Agent[], skill: SkillKey) {
  return agents.filter(({ access }) =>
    (access.skills === null || access.skills.includes(skillKey(skill)))
    && (skill.scope === 'global' || access.projects === null || access.projects.includes(skill.scope)))
}
