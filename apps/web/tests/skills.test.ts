import type { Skill } from '../../../packages/contracts/contracts'
import type { Agent } from '../../../packages/contracts/generated/typescript/Agent'
import { expect, it } from 'vitest'
import { manifestParts } from '../src/skill-bundle'
import {
  agentsWithSkill,
  skillGroups,
  skillPath,
  skillPlace,
} from '../src/skills'

const projects = [{ id: 'p-site', name: 'Website' }, { id: 'p-api', name: 'API' }]

function skill(scope: string, name: string, description = '', label?: string) {
  return {
    scope,
    name,
    description,
    source: label ? { label } : null,
  } as unknown as Skill
}

function agent(id: string, skills: string[] | null, allowed: string[] | null) {
  return { id, access: { skills, projects: allowed } } as unknown as Agent
}

it('says where a skill can be used', () => {
  expect(skillPlace('global', projects)).toBe('Everywhere')
  expect(skillPlace('p-api', projects)).toBe('API only')
  expect(skillPlace('p-gone', projects)).toBe('One project only')
})

it('addresses a skill by its place and name', () => {
  expect(skillPath({ scope: 'global', name: 'read me' })).toBe('/skills/global/read%20me')
})

it('groups skills usable everywhere first, then by project, each by name', () => {
  const skills = [skill('p-site', 'ship'), skill('global', 'write'), skill('p-api', 'probe'), skill('global', 'audit')]
  expect(skillGroups(skills, projects).map(group => [group.title, group.skills.map(item => item.name)])).toEqual([
    ['Everywhere', ['audit', 'write']],
    ['API only', ['probe']],
    ['Website only', ['ship']],
  ])
})

it('finds a skill by its name, description, source or project', () => {
  const skills = [skill('global', 'audit', 'Read a change'), skill('global', 'write', '', 'acme/skills'), skill('p-site', 'ship')]
  const found = (query: string) => skillGroups(skills, projects, query).flatMap(group => group.skills.map(item => item.name))
  expect(found(' AUD ')).toEqual(['audit'])
  expect(found('a change')).toEqual(['audit'])
  expect(found('acme')).toEqual(['write'])
  expect(found('website')).toEqual(['ship'])
  expect(found('nothing')).toEqual([])

  // What stands for the skills of a project is found by the title it shows.
  const unread = { ...skill('p-api', 'repository-unavailable'), valid: false, path: 'repository:p-api/' } as Skill
  expect(skillGroups([unread], projects, 'cannot be read')).toHaveLength(1)
  expect(skillGroups([unread], projects, 'unavailable')).toHaveLength(0)
})

it('names the agents a skill reaches', () => {
  const agents = [
    agent('everything', null, null),
    agent('chosen', ['global/audit'], []),
    agent('website', null, ['p-site']),
    agent('granted elsewhere', ['p-site/ship'], ['p-api']),
    agent('none', [], null),
  ]
  const having = (scope: string, name: string) => agentsWithSkill(agents, { scope, name }).map(item => item.id)
  expect(having('global', 'audit')).toEqual(['everything', 'chosen', 'website'])
  expect(having('p-site', 'ship')).toEqual(['everything', 'website'])
})

it('separates the fields of a manifest from its instructions', () => {
  expect(manifestParts('---\r\nname: "audit"\r\nlicense: MIT\r\n---\r\n# Audit\n')).toEqual({
    fields: [['name', 'audit'], ['license', 'MIT']],
    body: '# Audit\n',
  })
  expect(manifestParts('---\nallowed-tools:\n  - Bash\n  - "Read"\ndescription: >-\n  Read a change\n  before it ships\nempty:\n---\n').fields).toEqual([
    ['allowed-tools', 'Bash, Read'],
    ['description', 'Read a change before it ships'],
    ['empty', ''],
  ])
  expect(manifestParts('---\nmetadata:\n  author: example-org\n  version: "1.0"\ndescription: >-\n  Use when someone says "ship it"\n  or asks "is it ready"\nnote: "one\n  two"\n---\n').fields).toEqual([
    ['metadata', 'author: example-org, version: 1.0'],
    ['description', 'Use when someone says "ship it" or asks "is it ready"'],
    ['note', 'one two'],
  ])
  expect(manifestParts('# Audit\n')).toEqual({ fields: [], body: '# Audit\n' })
})
