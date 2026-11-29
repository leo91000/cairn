/** Connections, plugins and MCP servers share one Integrations entry and its tabs. */
export const integrationPaths = ['/connections', '/plugins', '/mcps']

/** Pages that open the Settings mode: what equips the agents, then installation and account settings. */
const settingsPaths = ['/agents', '/projects', '/skills', ...integrationPaths, '/nodes', '/settings']

export function settingsPage(path: string) {
  return settingsPaths.some(prefix => path === prefix || path.startsWith(`${prefix}/`))
}

export function integrationPage(path: string) {
  return integrationPaths.some(prefix => path === prefix || path.startsWith(`${prefix}/`))
}
