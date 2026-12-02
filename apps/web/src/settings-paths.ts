import type { InjectionKey, Ref } from 'vue'
import type { Router } from 'vue-router'

/** Restore focus when the phone section list remounts after Back to settings. */
export const pendingPhoneSectionFocus = new WeakMap<Router, string>()

export const focusSettingsDestinationKey: InjectionKey<() => void> = Symbol('focus Settings destination')
export const phoneLayoutKey: InjectionKey<Readonly<Ref<boolean>>> = Symbol('phone layout')

/** Connections, plugins and MCP servers share one Integrations entry and its tabs. */
export const integrationPaths = ['/connections', '/plugins', '/mcps']

export function settingsKeyboardDestination(path: string, currentPath: string) {
  return path === '/connections' && integrationPaths.includes(currentPath) ? currentPath : path
}

/** Pages that open the Settings mode: what equips the agents, then installation and account settings. */
const settingsPaths = ['/agents', '/projects', '/skills', ...integrationPaths, '/nodes', '/settings']

export function settingsPage(path: string) {
  return settingsPaths.some(prefix => path === prefix || path.startsWith(`${prefix}/`))
}

export function integrationPage(path: string) {
  return integrationPaths.some(prefix => path === prefix || path.startsWith(`${prefix}/`))
}
