import { describe, expect, it } from 'vitest'
import { workspaceSection } from '../src/workspace-section'

describe('workspace section', () => {
  it('gives every page of the workspace one place in the rail', () => {
    expect(workspaceSection('/')).toBe('fil')
    expect(workspaceSection('/chats')).toBe('fil')
    expect(workspaceSection('/chats/quiet-river')).toBe('fil')
    expect(workspaceSection('/agents')).toBe('agents')
    expect(workspaceSection('/agents/main')).toBe('agents')
    expect(workspaceSection('/rules')).toBe('rules')
    expect(workspaceSection('/settings')).toBe('settings')
    expect(workspaceSection('/settings/installation')).toBe('settings')
    for (const path of ['/projects', '/skills', '/connections', '/mcps', '/nodes'])
      expect(workspaceSection(path), path).toBe('space')
  })

  it('does not take a page that only starts like another', () => {
    expect(workspaceSection('/chatsmith')).toBeUndefined()
    expect(workspaceSection('/authorize')).toBeUndefined()
  })
})
