import type { LocationQueryRaw, RouteLocationResolved } from 'vue-router'
import { createRouter, createWebHistory } from 'vue-router'
import {
  installationRoute,
  ownerPage,
  redirect,
  state,
} from './api'
import {
  accountKeyboardFocusParam,
  accountSettingsUrl,
  beaconOrigin,
  centralAccount,
  forwardWorkspaceReturn,
  installationSubdomains,
  installationUrl,
  rememberAccountDraftReturn,
  rememberWorkingDraft,
  workspaceKeyboardDestination,
  workspaceKeyboardReturnParam,
} from './beacon-location'
import { transferInstallationDrafts, transferParameter } from './draft-transfer'
import { preloadQuietly } from './web-update'
import { newComposerHash } from './workspace-actions'
import {
  accountDraftReturnParam,
  activeAccountDraftReturnId,
  activeWorkingDraftId,
  activeWorkingDraftScope,
  stashAccountDrafts,
} from './workspace-drafts'

function leavesCentralAccount(path: string) {
  return installationSubdomains && installationRoute && state.ready && state.authenticated && centralAccount && path !== '/settings/account'
}

function installationDestination(path: string) {
  return forwardWorkspaceReturn(new URL(installationUrl(installationRoute, path)), installationRoute)
}

export async function startConversationFromCentralAccount(text: string, keyboard: boolean, query?: LocationQueryRaw) {
  if (!leavesCentralAccount('/chats'))
    return false

  const { accountId, installationId } = state
  const destination = installationDestination('/chats')
  for (const [key, value] of Object.entries(query ?? {})) {
    if (typeof value === 'string' && value)
      destination.searchParams.set(key, value)
  }

  destination.hash = newComposerHash
  if (keyboard)
    destination.searchParams.set(workspaceKeyboardReturnParam, workspaceKeyboardDestination)

  if (text) {
    const id = await transferInstallationDrafts(installationId, installationRoute, accountId, { conversationText: text })
    if (!leavesCentralAccount('/chats') || state.redirecting || state.signingOut
      || state.accountId !== accountId || state.installationId !== installationId) {
      return true
    }

    if (!id)
      throw new Error('Unable to transfer the conversation draft. Please try again.')
    destination.searchParams.set(transferParameter, id)
  }

  redirect(destination.href)
  return true
}

export function workspaceNavigationTarget(to: RouteLocationResolved, keyboard: boolean) {
  if (keyboard && leavesCentralAccount(to.path)) {
    return {
      path: to.path,
      query: { ...to.query, [workspaceKeyboardReturnParam]: workspaceKeyboardDestination },
      hash: to.hash,
    }
  }

  return to.fullPath
}

// Vite remembers a stylesheet as seen before it finishes loading. Reuse
// the whole import so navigation waits for its CSS and sees any failure.
function workspacePage<T>(load: () => Promise<T>) {
  let request: Promise<T> | undefined
  return () => request ??= load()
}

const loadRules = workspacePage(() => import('./views/Rules.vue'))
const loadSettings = workspacePage(() => import('./views/Settings.vue'))

// Use the same imports as the router. A failed speculative import leaves
// navigation and the normal chunk recovery path in control.
export function preloadWorkspacePages() {
  const load = () => {
    if (!document.hidden && navigator.onLine && state.authenticated && !state.signingOut && !state.redirecting)
      preloadQuietly(loadRules(), loadSettings())
  }

  if (window.requestIdleCallback) {
    const id = window.requestIdleCallback(load, { timeout: 3000 })
    return () => window.cancelIdleCallback(id)
  }

  const timer = window.setTimeout(load, 1000)
  return () => window.clearTimeout(timer)
}

export function workspaceRouter(base = '/') {
  const router = createRouter({
    history: createWebHistory(base),
    routes: [
      { path: '/', component: () => import('./views/Fil.vue') },
      { path: '/chats/:id?', component: () => import('./views/Chats.vue') },
      { path: '/plugins', component: () => import('./views/Plugins.vue') },
      { path: '/plugins/oauth/callback', component: () => import('./views/PluginOAuthCallback.vue'), props: { embedded: true } },
      { path: '/plugins/:id', component: () => import('./views/PluginGeneric.vue') },
      { path: '/mcps', component: () => import('./views/Mcps.vue') },
      { path: '/mcps/callback', component: () => import('./views/McpCallback.vue') },
      { path: '/mcps/:id', component: () => import('./views/McpPage.vue') },
      { path: '/rules', component: loadRules },
      { path: '/rules/new', component: () => import('./views/RuleEditor.vue') },
      { path: '/rules/:id/edit', component: () => import('./views/RuleEditor.vue') },
      {
        path: '/agents',
        component: () => import('./views/Resources.vue'),
        props: { kind: 'agents' },
      },
      { path: '/agents/:id', component: () => import('./views/AgentPage.vue') },
      { path: '/agents/:id/configuration/:provider(codex|claude|opencode|antigravity)', meta: { configurationActions: true }, component: () => import('./views/CodingAgentConfiguration.vue') },
      {
        path: '/projects',
        component: () => import('./views/Resources.vue'),
        props: { kind: 'projects' },
      },
      { path: '/skills', component: () => import('./views/Skills.vue') },
      {
        path: '/connections',
        component: () => import('./views/Connections.vue'),
      },
      { path: '/nodes', component: () => import('./views/Nodes.vue') },
      { path: '/settings/:section(account|installation|sensitive)?', component: loadSettings },
      { path: '/settings/coding-agents/:provider(codex|claude|opencode|antigravity)', meta: { configurationActions: true }, component: () => import('./views/CodingAgentConfiguration.vue') },
      // Consent belongs to the account, not an installation: Beacon's page shows the signed-in
      // account and the installation it last used.
      {
        path: '/authorize',
        component: { render: () => null },
        beforeEnter: (to) => {
          const target = new URL(to.fullPath, beaconOrigin)
          // Beacon's own page renders consent itself; only leave an installation's copy.
          if (target.origin === window.location.origin && target.pathname === window.location.pathname)
            return true
          redirect(target.href)
          return false
        },
      },
      { path: '/:pathMatch(.*)*', redirect: '/' },
    ],
  })
  router.beforeEach((to, from) => {
    if (to.path === '/' && typeof to.query.rule === 'string')
      return { path: '/rules', query: to.query }

    if (installationSubdomains && installationRoute && state.ready && state.authenticated
      && !centralAccount && to.path === '/settings/account') {
      const keyboard = to.query[accountKeyboardFocusParam] === '1'
      redirect(accountSettingsUrl(installationRoute, false, state.accountId, state.installationId, keyboard))
      return false
    }

    if (leavesCentralAccount(to.path)) {
      redirect(installationDestination(to.fullPath).href)
      return false
    }

    if (!installationSubdomains && state.accountId && state.installationId
      && to.path === '/settings/account' && from.path !== '/settings/account'
      && !(accountDraftReturnParam in to.query)) {
      const draftReturn = stashAccountDrafts(state.accountId, state.installationId, { linkToWorkspace: true })
        ?? activeAccountDraftReturnId({ accountId: state.accountId, installationId: state.installationId })
      if (draftReturn) {
        // Browser Back returns to this entry without following the Account link.
        rememberAccountDraftReturn(draftReturn)
        rememberWorkingDraft(activeWorkingDraftId(), activeWorkingDraftScope())
        return { path: to.path, query: { ...to.query, [accountDraftReturnParam]: draftReturn }, hash: to.hash }
      }
    }

    return state.installationRole === 'member' && ownerPage(to.path) ? '/settings' : true
  })
  router.afterEach((to, _from, failure) => {
    if (failure)
      return
    if (activeWorkingDraftId())
      rememberWorkingDraft(activeWorkingDraftId(), activeWorkingDraftScope())
    if (state.accountId && state.installationId && to.path !== '/settings/account') {
      const recoveryReturnId = activeAccountDraftReturnId({
        accountId: state.accountId,
        installationId: state.installationId,
      })
      if (recoveryReturnId)
        rememberAccountDraftReturn(recoveryReturnId)
    }
  })
  return router
}
