import { settingsPage } from './settings-paths'

export type WorkspaceSection = 'fil' | 'agents' | 'rules' | 'space' | 'settings'

/** The place of the workspace a page belongs to: it lights the rail and chooses the list beside it. */
export function workspaceSection(path: string): WorkspaceSection | undefined {
  const within = (prefix: string) => path === prefix || path.startsWith(`${prefix}/`)
  if (path === '/' || within('/chats'))
    return 'fil'
  if (within('/rules'))
    return 'rules'
  if (within('/agents'))
    return 'agents'
  if (within('/settings'))
    return 'settings'
  return settingsPage(path) ? 'space' : undefined
}

/** Whether a page takes the place of the list beside it. */
export function fullWidthPage(path: string) {
  return path.startsWith('/rules/')
}
