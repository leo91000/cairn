import type { Agent } from '../../../packages/contracts/contracts'
import type { PluginConnection } from '../src/plugins'
import { describe, expect, it } from 'vitest'
import { agentDisplayNames } from '../src/plugin-generic-helpers'

const connection = { agentIds: ['reviewer', 'writer'] } as PluginConnection
const reviewer = { id: 'reviewer', name: 'Reviewer' } as Agent

describe('agents named by a plugin connection', () => {
  it('says that an agent was removed only when the agents were read', () => {
    expect(agentDisplayNames(connection, [reviewer], true)).toEqual(['Reviewer', 'Removed agent'])
    expect(agentDisplayNames(connection, [reviewer], false)).toEqual(['2, not known by name yet'])
    expect(agentDisplayNames({ ...connection, agentIds: ['reviewer'] }, [reviewer], false)).toEqual(['Reviewer'])
    expect(agentDisplayNames({ ...connection, agentIds: [] }, [], false)).toEqual([])
  })
})
