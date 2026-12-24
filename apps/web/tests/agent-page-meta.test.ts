import { expect, it } from 'vitest'
import { agentTab, formatListNames } from '../src/agent-page-meta'

it('opens the tab a section is written on, so links to a section keep working', () => {
  expect(agentTab(undefined, undefined)).toBe('activity')
  expect(agentTab(undefined, 'access')).toBe('access')
  expect(agentTab(undefined, 'anything')).toBe('activity')
  expect(agentTab('identity', undefined)).toBe('settings')
  expect(agentTab('advanced', 'access')).toBe('settings')
  expect(agentTab('nodes', undefined)).toBe('access')
  expect(agentTab('powers', 'settings')).toBe('access')
})

it('names the first targets and counts the others', () => {
  expect(formatListNames(['a', 'b'], id => id.toUpperCase())).toBe('A, B')
  expect(formatListNames(['a', 'b', 'c', 'd', 'e'], id => id)).toBe('a, b, c +2')
})
