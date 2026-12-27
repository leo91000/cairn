import { describe, expect, it } from 'vitest'
import { fullWidthPage, workspaceSection } from '../src/workspace-section'

describe('workspace section', () => {
  it('gives every page of the workspace one place in the rail', () => {
    expect(workspaceSection('/')).toBe('fil')
    expect(workspaceSection('/chats')).toBe('fil')
    expect(workspaceSection('/chats/quiet-river')).toBe('fil')
    expect(workspaceSection('/agents')).toBe('agents')
    expect(workspaceSection('/agents/main')).toBe('agents')
    expect(workspaceSection('/rules')).toBe('rules')
    expect(workspaceSection('/rules/')).toBe('rules')
    expect(workspaceSection('/settings')).toBe('settings')
    expect(workspaceSection('/settings/installation')).toBe('settings')
    for (const path of ['/projects', '/skills', '/connections', '/mcps', '/nodes'])
      expect(workspaceSection(path), path).toBe('space')
  })

  it('leaves the whole width to the rule editor, not to the rules', () => {
    expect(['/rules', '/rules/', '/rules/new', '/rules/8d/edit', '/agents/main'].filter(fullWidthPage)).toEqual(['/rules/new', '/rules/8d/edit'])
  })

  it('does not take a page that only starts like another', () => {
    expect(workspaceSection('/chatsmith')).toBeUndefined()
    expect(workspaceSection('/authorize')).toBeUndefined()
  })
})
