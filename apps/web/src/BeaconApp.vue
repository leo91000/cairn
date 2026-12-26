<script setup lang="ts">
import type {
  AccountSession,
  BeaconInstallation,
  DeviceReview,
  preloadBeaconAccount,
} from './beacon-session'
import {
  computed,
  defineAsyncComponent,
  nextTick,
  onMounted,
  onScopeDispose,
  provide,
  ref,
  watch,
} from 'vue'
import { useRouter } from 'vue-router'
import { analytics } from './analytics'
import {
  accountSessionEnded,
  endUnauthenticatedBeaconSession,
  installationRoute,
  logoutAccount,
  redirect,
  state,
} from './api'
import App from './App.vue'
import {
  accountKeyboardFocusParam,
  accountSettingsLocation,
  accountSettingsUrl,
  accountWorkspaceDestination,
  beaconOrigin,
  centralAccount,
  forwardWorkspaceReturn,
  installationHost,
  installationSubdomains,
  installationUrl,
  markWorkspaceKeyboardReturn,
  rememberAccountDraftReturn,
  rememberPreference,
  rememberTabWorkingDraft,
  rememberWorkingDraft,
  sanitizeWorkspaceReturnUrl,
  sharedPreference,
  tabWorkingDraftId,
  workspaceReturn,
} from './beacon-location'
import {
  beaconOAuthReturnParam,
  pruneBeaconOAuthReturns,
  saveBeaconOAuthReturn,
  takeBeaconOAuthReturn,
} from './beacon-oauth-return'
import {
  beaconAccountRequest,
  beaconInstallationRequest,
  buildInstallationOptions,
  installationStatus,
  signedOutSession,
} from './beacon-session'
import { startClientPerformance } from './client-performance-runtime'
import AccountMenu from './components/AccountMenu.vue'
import AccountMethods from './components/AccountMethods.vue'
import AccountSecurity from './components/AccountSecurity.vue'
import AuthStage from './components/AuthStage.vue'
import CairnStones from './components/CairnStones.vue'
import EmailSignIn from './components/EmailSignIn.vue'
import Icon from './components/Icon.vue'
import InstallationClaimCode from './components/InstallationClaimCode.vue'
import InstallationSharing from './components/InstallationSharing.vue'
import Modal from './components/Modal.vue'
import NotificationSettings from './components/NotificationSettings.vue'
import PendingInvitations from './components/PendingInvitations.vue'
import SettingsRow from './components/SettingsRow.vue'
import SettingsSection from './components/SettingsSection.vue'
import SocialBrandIcon from './components/SocialBrandIcon.vue'
import UiAlert from './components/UiAlert.vue'
import UiButton from './components/UiButton.vue'
import UiHelp from './components/UiHelp.vue'
import VirtualSelect from './components/VirtualSelect.vue'
import WebUpdateNotice from './components/WebUpdateNotice.vue'
import { restoreInstallationDrafts, transferInstallationDrafts, transferParameter } from './draft-transfer'
import { resetFilView } from './fil-view'
import {
  Fingerprint,
  House,
  LogOut,
  Settings,
} from './icons'
import { useInstallationAvailability } from './installation-availability'
import { connectionTone, installationKey } from './installation-context'
import { focusAfterAsyncAction, restoreUnclaimedFocus, useBusyFocus } from './navigation-focus'
import Authorize from './views/Authorize.vue'
import {
  accountDraftReturnParam,
  activeWorkingDraftId,
  clearPendingWorkspaceDrafts,
  rememberDraftAccount,
  restoreAccountDrafts,
  workspaceDraftStorageScope,
} from './workspace-drafts'

const props = defineProps<{ accountDraftReturn?: string, initialRead?: ReturnType<typeof preloadBeaconAccount> }>()
let pendingAccountDraftReturn = props.accountDraftReturn
let restoredDraftScope = ''
const PrivacyPolicy = defineAsyncComponent(() => import('./views/PrivacyPolicy.vue'))
const PluginOAuthCallback = defineAsyncComponent(() => import('./views/PluginOAuthCallback.vue'))
const PerformanceSettings = defineAsyncComponent(() => import('./components/PerformanceSettings.vue'))
const appRouter = useRouter()
const performanceDiagnostics = startClientPerformance(appRouter)
const stopAnalyticsRouter = analytics.attachRouter(appRouter)
onScopeDispose(() => {
  performanceDiagnostics.stop()
  stopAnalyticsRouter()
})

const session = ref<AccountSession | null>(null)
const options = ref({ google: false, github: false, passkeys: false })
const showMethods = ref(false)
const showSecurity = ref(false)
const showIdentityConfirmation = ref(false)
const accountDevices = ref<InstanceType<typeof AccountSecurity>>()
const accountStage = ref<InstanceType<typeof AuthStage>>()
const accountView = computed(() => showIdentityConfirmation.value ? 'confirmation' : showSecurity.value ? 'security' : showMethods.value ? 'methods' : undefined)
// Outside an installation each of these replaces the page: the keyboard goes to its title, and back to what opened it.
watch(accountView, async (_view, left) => {
  await nextTick()
  const stage: HTMLElement | undefined = accountStage.value?.$el
  if (!stage || !session.value?.authenticated)
    return

  restoreUnclaimedFocus(document, left && stage.querySelector<HTMLElement>(`[data-opens="${left}"]`))
  || restoreUnclaimedFocus(document, stage.querySelector<HTMLElement>('h1[tabindex="-1"]'))
}, { flush: 'post' })
const confirmationTitle = ref('')
const showNotifications = ref(false)
const showPerformance = ref(false)
const ready = ref(false)
const navigationPending = ref(false)
const email = ref('')
const hasAlternativeSignIn = computed(() => options.value.passkeys || options.value.google || options.value.github)
const busy = ref(false)
const methodBusy = ref(false)
const error = ref('')
// The account page is long: a refused sign-out is said beside its button, at the end.
const signOutRefused = ref(false)
watch(error, () => signOutRefused.value = false, { flush: 'sync' })
const claimCode = ref('')
const claimPending = ref(false)
const claimCodePanel = ref<InstanceType<typeof InstallationClaimCode>>()
const installationsPage = ref<HTMLElement>()
// Every control of the page is disabled while it acts. A request for a new command moves the keyboard itself.
useBusyFocus(() => busy.value, undefined, () => claimPending.value ? null : installationsPage.value)
const confirmLeave = ref(false)
const invitationsPage = new URLSearchParams(window.location.search).has('invitations')
const editingName = ref(false)
const installationName = ref('')
const subdomain = ref(installationHost)
const subdomainError = ref('')
const domainSuffix = new URL(beaconOrigin).host
const deviceCode = ref('')
const deviceReview = ref<DeviceReview | null>(null)
const claimStatus = ref('')
const deviceError = ref('')
const confirmDetach = ref(false)
const confirmForget = ref(false)
const installation = ref<BeaconInstallation | null>(null)
const router = useRouter()
const installationOptions = computed(() => buildInstallationOptions(session.value?.installations ?? []))
const authorizePage = window.location.pathname === '/authorize'
const claimPage = window.location.pathname === '/claim'
const privacyPage = window.location.pathname === '/privacy'
const pluginCallbackPage = centralAccount && window.location.pathname === '/plugins/oauth/callback'
const pluginCallbackLocation = `${window.location.pathname}${window.location.search}`
const pluginCallbackParameters = pluginCallbackPage ? Object.fromEntries(new URLSearchParams(window.location.search)) : undefined

// Keep the provider response in this page's memory while the owner signs in.
// No callback query should remain in browser history or the login page's links.
if (pluginCallbackPage)
  window.history.replaceState(null, '', window.location.pathname)

const accountPage = window.location.pathname.endsWith('/settings/account')
const accountUrlParams = new URL(window.location.href).searchParams
const accountReturn = accountUrlParams.get('return_to')
const accountWorkspaceReturn = accountUrlParams.get('workspace_return')

watch(deviceCode, () => deviceReview.value = null)

watch(session, (value) => {
  const previousAccount = state.accountId
  const previousInstallation = state.installationId
  state.accountId = value?.account?.id || ''
  state.csrf = value?.csrf || ''
  const requested = installationRoute
  installation.value = value?.authenticated
    ? value.installations.find(item => item.id === requested || item.slug === requested) || null
    : null
  state.installationId = installation.value?.id || ''
  state.installationSlug = installation.value?.slug || ''
  state.authenticated = value?.authenticated || false
  state.ready = ready.value
  if (!value?.authenticated || (previousAccount && state.accountId !== previousAccount) || (previousInstallation && state.installationId !== previousInstallation)) {
    clearPendingWorkspaceDrafts()
    restoredDraftScope = ''
    resetFilView()
  }

  if (!value?.authenticated) {
    analytics.setContext({ installationRole: 'none', transportRoute: 'none' })
    if (previousAccount)
      analytics.reset()
    else
      analytics.resetIfIdentified()
    if (installationHost && !state.signingOut && !state.redirecting) {
      const login = new URL('/', beaconOrigin)
      login.searchParams.set('return_to', sanitizeWorkspaceReturnUrl(new URL(window.location.href)).href)
      redirect(login.href)
    }

    return
  }

  if (previousAccount && state.accountId !== previousAccount)
    analytics.reset()
  if (value.account?.id)
    analytics.identify(value.account.id, value.account.email || '')
  analytics.setContext({ installationRole: installation.value?.role ?? 'none' })

  if (state.accountId && state.accountId !== previousAccount)
    rememberDraftAccount(state.accountId)

  if (installationHost && accountPage) {
    const keyboard = accountUrlParams.get(accountKeyboardFocusParam) === '1'
    redirect(`${accountSettingsUrl(installationHost, false, state.accountId, state.installationId, keyboard)}${window.location.hash}`)
    return
  }

  const returnTo = workspaceReturn(accountReturn, value.installations)
  if (centralAccount && returnTo && !accountPage) {
    redirect(returnTo)
    return
  }

  if (installation.value?.slug) {
    const current = new URL(window.location.href)
    const rest = installationHost
      ? `${current.pathname}${current.search}${current.hash}`
      : `${current.pathname.slice(`/installations/${requested}`.length) || '/'}${current.search}${current.hash}`
    if (!(installationSubdomains && centralAccount && accountPage)) {
      const destination = installationUrl(installation.value.slug, rest)
      if (destination !== current.href) {
        void navigateInstallation(installation.value, destination)
        return
      }
    }
    else if (requested !== installation.value.slug) {
      current.pathname = current.pathname.replace(`/installations/${requested}`, `/installations/${installation.value.slug}`)
      redirect(current.href)
      return
    }
  }

  state.installationOnline = installation.value?.online
  state.installationUpdateRequired = installation.value?.updateRequired ?? false
  if (requested && !installation.value) {
    error.value = 'This installation is unavailable or no longer accessible to your Cairn account.'
    return
  }

  state.installationRole = installation.value?.role || 'owner'

  if (installation.value) {
    const scope = { accountId: state.accountId, installationId: installation.value.id }
    const scopeId = JSON.stringify(scope)
    if (scope.accountId && restoredDraftScope !== scopeId) {
      const scopeKey = workspaceDraftStorageScope(scope)
      const workingId = window.history.state?.cairnWorkingDraftId ?? tabWorkingDraftId(scopeKey)
      const restored = restoreAccountDrafts(pendingAccountDraftReturn, workingId, scope)
      if (restored) {
        pendingAccountDraftReturn = undefined
        rememberAccountDraftReturn()
      }
      else if (pendingAccountDraftReturn) {
        rememberAccountDraftReturn(pendingAccountDraftReturn)
      }

      if (installationHost) {
        try {
          restoreInstallationDrafts(scope.installationId, scope.accountId)
        }
        catch { error.value = 'Unable to restore your drafts. Reload to try again.' }
      }

      const activeId = activeWorkingDraftId()
      if (restored || activeId)
        rememberWorkingDraft(activeId, scopeKey)
      else if (workingId)
        rememberTabWorkingDraft(scopeKey, undefined)
      restoredDraftScope = scopeId
    }

    try {
      localStorage.setItem(`cairn-current-installation:${value.account?.id}`, installation.value.id)
      rememberPreference(`cairn_installation_${value.account?.id}`, installation.value.id)
    }
    catch {}
  }

  if (!requested && value.installations.length && !claimPage && !invitationsPage && !authorizePage && !pluginCallbackPage) {
    const remembered = rememberedInstallation(value.account?.id)

    openInstallation(value.installations.find(item => item.id === remembered) || value.installations[0]!)
  }
}, { flush: 'sync' })

watch(() => state.authenticated, (authenticated) => {
  if (!authenticated)
    resetFilView()
  if (!authenticated && session.value?.authenticated) {
    session.value = null
    installation.value = null
    showMethods.value = false
    showSecurity.value = false
    showIdentityConfirmation.value = false
  }
})

const accountRequest = (route: string, body?: unknown) => beaconAccountRequest(route, session.value?.csrf || '', body)

function rememberedInstallation(accountId?: string) {
  try {
    return sharedPreference(`cairn_installation_${accountId}`) || localStorage.getItem(`cairn-current-installation:${accountId}`) || ''
  }
  catch {
    return ''
  }
}

async function loadSession() {
  busy.value = true
  error.value = ''
  try {
    const read = (route: string) => props.initialRead?.(route) ?? accountRequest(route)
    const request = read('session').then((account: AccountSession | null) => {
      const current = account === null ? signedOutSession : account
      if (current?.authenticated === false && current.account === null)
        endUnauthenticatedBeaconSession({ preserveOAuthReturns: true })
      return current
    })
    const [account, available] = await Promise.all([request, read('options')])
    analytics.configure(available?.posthog)
    session.value = account
    options.value = available
    ready.value = true
    state.ready = true
    await nextTick()
    if (!state.redirecting) {
      if (!account?.authenticated && !claimPage && !authorizePage)
        analytics.trackScreen('sign_in')
      else
        analytics.trackRoute(appRouter.currentRoute?.value)
    }
  }
  catch {
    error.value = 'Unable to reach Cairn. Please try again.'
  }
  finally {
    busy.value = false
  }
}

async function signOut() {
  if (state.signingOut)
    return
  state.signingOut = true
  const leavingInstallation = !!installationRoute
  busy.value = true
  error.value = ''
  try {
    await logoutAccount()
    session.value = null
    showMethods.value = false
    showSecurity.value = false
    showIdentityConfirmation.value = false
    installation.value = null
    claimCode.value = ''
    deviceCode.value = ''
    deviceReview.value = null
    claimStatus.value = ''
    deviceError.value = ''
    confirmDetach.value = false
    confirmForget.value = false
    state.installationId = ''
    email.value = ''
    if (leavingInstallation)
      window.location.assign(`${beaconOrigin}/`)
  }
  catch (cause) {
    error.value = cause instanceof Error ? cause.message : 'Unable to sign out. Please try again.'
    signOutRefused.value = true
  }
  finally {
    busy.value = false
    state.signingOut = false
  }
}

function openMethods() {
  if (installation.value)
    void router.push('/settings/account')
  else
    showMethods.value = true
}

function openAccountSettings(keyboard: boolean) {
  void router.push(accountSettingsLocation(keyboard))
}

function openIdentityConfirmation(title: string) {
  if (installationHost) {
    redirect(accountSettingsUrl(installationHost, true, state.accountId, state.installationId))
    return
  }

  confirmationTitle.value = title
  showIdentityConfirmation.value = true
}

async function passkey() {
  busy.value = true
  error.value = ''
  try {
    if (!window.PublicKeyCredential?.parseCreationOptionsFromJSON || !PublicKeyCredential.parseRequestOptionsFromJSON)
      throw new Error('Passkeys are unavailable in this browser. Use another sign-in method.')
    const start = await accountRequest('passkeys/login/start', {})
    analytics.track('sign_in_started', { method: 'passkey' })
    const credential = await navigator.credentials.get({ publicKey: PublicKeyCredential.parseRequestOptionsFromJSON(start.options.publicKey) })
    if (!(credential instanceof PublicKeyCredential))
      throw new Error('Passkey operation cancelled. Please try again.')
    const result = await accountRequest('passkeys/login/finish', {
      challenge: start.challenge,
      credential: credential.toJSON(),
    })
    session.value = result
  }
  catch (cause) {
    error.value = cause instanceof DOMException
      ? 'Passkey operation cancelled or unavailable. You can use another sign-in method.'
      : cause instanceof Error ? cause.message : 'Unable to use this passkey.'
  }
  finally {
    busy.value = false
  }
}

const installationRequest = (route: string, body?: unknown, method: 'POST' | 'DELETE' = 'POST') => beaconInstallationRequest(route, session.value?.csrf || '', body, method)

async function leaveInstallation() {
  if (!installation.value)
    return
  busy.value = true
  error.value = ''
  try {
    const response = await fetch(`/api/installations/${encodeURIComponent(installation.value.id)}/sharing/membership`, {
      method: 'DELETE',
      headers: { 'X-CSRF-Token': state.csrf },
    })
    if (!response.ok) {
      const value = await response.json()
      throw new Error(value.error || 'Unable to leave this installation.')
    }

    redirect(`${beaconOrigin}/`)
  }
  catch (cause) {
    error.value = cause instanceof Error ? cause.message : 'Unable to leave this installation.'
  }
  finally {
    busy.value = false
  }
}

async function reviewDevice() {
  busy.value = true
  deviceError.value = ''
  claimStatus.value = ''
  deviceReview.value = null
  try {
    const value = await installationRequest('device-claim/preview', { code: deviceCode.value })
    deviceReview.value = { ...value, code: deviceCode.value }
  }
  catch (cause) {
    deviceError.value = cause instanceof Error ? cause.message : 'Unable to review the installation.'
  }
  finally {
    busy.value = false
  }
}

async function approveDevice() {
  if (!deviceReview.value)
    return
  busy.value = true
  deviceError.value = ''
  claimStatus.value = ''
  try {
    await installationRequest('device-claim', { code: deviceReview.value.code, confirmation: deviceReview.value.confirmation })
    deviceCode.value = ''
    deviceReview.value = null
    claimStatus.value = 'Installation approved. Finish cairn claim, then restart your manager and refresh installations.'
  }
  catch (cause) {
    deviceError.value = cause instanceof Error ? cause.message : 'Unable to claim the installation.'
  }
  finally {
    busy.value = false
  }
}

async function detachInstallation() {
  if (!installation.value)
    return
  busy.value = true
  error.value = ''
  try {
    await installationRequest(`${installation.value.id}/detach`)
    redirect(`${beaconOrigin}/`)
  }
  catch (cause) {
    error.value = cause instanceof Error ? cause.message : 'Unable to detach the installation.'
  }
  finally {
    busy.value = false
  }
}

async function forgetInstallation() {
  if (!installation.value)
    return
  busy.value = true
  error.value = ''
  try {
    await installationRequest(encodeURIComponent(installation.value.id), undefined, 'DELETE')
    redirect(`${beaconOrigin}/`)
  }
  catch (cause) {
    error.value = cause instanceof Error ? cause.message : 'Unable to revoke the installation.'
  }
  finally {
    busy.value = false
  }
}

async function addInstallation(event: MouseEvent) {
  if (claimPending.value)
    return

  const keyboard = event.detail === 0
  const opener = document.activeElement as HTMLElement | null
  claimPending.value = true
  error.value = ''
  claimCode.value = ''
  if (keyboard) {
    // Keep focus on the command while it is populated and the picker is disabled.
    await nextTick()
    focusAfterAsyncAction(document, opener, claimCodePanel.value?.commandField)
  }

  busy.value = true
  try {
    const value = await installationRequest('claim-code')
    claimCode.value = value.code
  }
  catch (cause) {
    error.value = cause instanceof Error ? cause.message : 'Unable to add an installation.'
  }
  finally {
    busy.value = false
    claimPending.value = false
  }

  if (keyboard && !claimCode.value) {
    await nextTick()
    focusAfterAsyncAction(document, opener, undefined)
  }
}

async function oauth(provider: 'google' | 'github') {
  busy.value = true
  error.value = ''
  let savedReturnId: string | undefined
  try {
    const wantsReturn = installationRoute || claimPage || authorizePage || pluginCallbackPage || (centralAccount && accountReturn)
    const returnId = wantsReturn ? crypto.randomUUID() : undefined
    if (returnId) {
      // Plugin OAuth callbacks carry provider codes and state: keep them in
      // tab-scoped sessionStorage and never fall back to persistent localStorage.
      const destination = pluginCallbackPage
        ? pluginCallbackLocation
        : claimPage ? '/claim' : `${window.location.pathname}${window.location.search}${window.location.hash}`
      if (!saveBeaconOAuthReturn(returnId, destination, { tabOnly: pluginCallbackPage })) {
        error.value = pluginCallbackPage
          ? 'Unable to preserve this sign-in return in browser session storage. Sign in with an email code or passkey on this page, or free session storage and try again.'
          : 'Unable to preserve this sign-in return in browser storage. Sign in with an email code or passkey on this page, or free browser storage and try again.'
        busy.value = false
        return
      }

      savedReturnId = returnId
    }

    analytics.track('sign_in_started', { method: provider })
    const start = await accountRequest(`oauth/${provider}/start`, { returnId })
    window.location.assign(start.url)
  }
  catch (cause) {
    if (savedReturnId)
      takeBeaconOAuthReturn(savedReturnId)
    error.value = cause instanceof Error ? cause.message : 'Unable to reach this sign-in provider.'
    busy.value = false
  }
}

async function navigateInstallation(value: { id: string, slug?: string }, destination: string, keyboardReturn = false) {
  if (navigationPending.value || state.redirecting)
    return
  navigationPending.value = true
  // Session readiness can arrive while drafts are transferring. Keep the
  // departing document from starting direct authorization during that wait.
  state.redirecting = true
  error.value = ''
  try {
    const target = new URL(destination, beaconOrigin)
    if (keyboardReturn)
      markWorkspaceKeyboardReturn(target)

    if (target.origin !== window.location.origin && value.slug) {
      const transferId = await transferInstallationDrafts(value.id, value.slug, session.value?.account?.id || '')
      if (transferId)
        target.searchParams.set(transferParameter, transferId)
    }

    redirect(target.href)
  }
  catch (cause) {
    navigationPending.value = false
    state.redirecting = false
    error.value = cause instanceof Error ? cause.message : 'Unable to open this installation.'
  }
}

function identityConfirmed() {
  showIdentityConfirmation.value = false
  error.value = ''
  accountDevices.value?.forgetRefusal()
  const destination = workspaceReturn(accountReturn, session.value?.installations || [])
  if (installationSubdomains && centralAccount && destination) {
    const target = new URL(destination)
    const slug = installation.value?.slug || installationRoute
    redirect(slug ? forwardWorkspaceReturn(target, slug).href : target.href)
  }
}

function openInstallation(value: { id: string, slug?: string, name: string }) {
  if (state.redirecting)
    return
  try {
    localStorage.setItem(`cairn-current-installation:${session.value?.account?.id}`, value.id)
    rememberPreference(`cairn_installation_${session.value?.account?.id}`, value.id)
  }
  catch {}

  const known = value.slug ? value : session.value?.installations.find(item => item.id === value.id)
  if (installationSubdomains && !known?.slug) {
    redirect(new URL(`/installations/${encodeURIComponent(value.id)}/`, beaconOrigin).href)
    return
  }

  void navigateInstallation(known || value, installationUrl(known?.slug || value.id))
}

function openCurrentAddress() {
  // A fresh document request follows Beacon's redirect, including the fragment.
  window.location.reload()
}

async function saveSubdomain() {
  if (!installation.value || busy.value || subdomain.value === installationHost)
    return
  busy.value = true
  subdomainError.value = ''
  const current = session.value
  try {
    const route = `${encodeURIComponent(installation.value.id)}/subdomain`
    const { slug } = await beaconInstallationRequest(route, state.csrf, { slug: subdomain.value }, 'PUT')
    if (session.value !== current)
      return
    const { pathname, search, hash } = window.location
    redirect(installationUrl(slug, pathname + search + hash))
  }
  catch (cause) {
    if (session.value !== current)
      return
    if (cause instanceof Error && cause.cause === 401) {
      endUnauthenticatedBeaconSession()
      return
    }

    subdomainError.value = cause instanceof Error ? cause.message : 'Unable to change this subdomain.'
  }
  finally {
    busy.value = false
  }
}

const renameButton = ref<InstanceType<typeof UiButton>>()
const nameField = ref<HTMLInputElement>()

async function openRename() {
  installationName.value = installation.value?.name ?? ''
  editingName.value = true
  await nextTick()
  nameField.value?.focus()
}

async function closeRename() {
  editingName.value = false
  await nextTick()
  restoreUnclaimedFocus(document, renameButton.value?.$el)
}

async function renameInstallation() {
  if (!installation.value || busy.value)
    return
  busy.value = true
  error.value = ''
  let renamed = false
  try {
    const response = await fetch(`/api/installations/${encodeURIComponent(installation.value.id)}`, {
      method: 'PATCH',
      headers: { 'Content-Type': 'application/json', 'X-CSRF-Token': state.csrf },
      body: JSON.stringify({ name: installationName.value }),
    })
    const result = await response.json()
    if (!response.ok)
      throw new Error(result.error || 'Unable to rename this installation.')
    installation.value.name = result.name
    renamed = true
  }
  catch (cause) {
    error.value = cause instanceof Error ? cause.message : 'Unable to rename this installation.'
  }
  finally {
    busy.value = false
  }

  if (renamed) {
    await closeRename()
    return
  }

  await nextTick()
  restoreUnclaimedFocus(document, nameField.value)
}

const { addressChanged } = useInstallationAvailability(session)

function selectInstallation(id: string) {
  const selected = session.value?.installations.find(item => item.id === id)
  if (selected) {
    analytics.track('installation_switched', { role: selected.role, online: selected.online })
    openInstallation(selected)
  }
}

const accountReturnUrl = computed(() => {
  if (!installationSubdomains || !centralAccount || !accountPage || !session.value)
    return undefined

  return accountWorkspaceDestination(installation.value, session.value.installations, accountWorkspaceReturn, accountReturn, accountUrlParams.get(accountDraftReturnParam))
})

const installationSummary = computed(() => {
  if (!installation.value)
    return ''

  const status = installationStatus(installation.value)
  if (status !== 'Online')
    return status
  return state.transportRoute === 'direct' ? 'Online, connected directly' : 'Online, through the relay'
})

// Phones hide the installation bar: the Fil header and the Connection sheet carry it instead.
provide(installationKey, {
  current: computed(() => installation.value && session.value
    ? {
        id: installation.value.id,
        name: installation.value.name,
        role: installation.value.role,
        online: installation.value.online,
        updateRequired: installation.value.updateRequired,
        status: installationStatus(installation.value),
        options: installationOptions.value,
        email: session.value.account?.email || '',
        disabled: busy.value || methodBusy.value || state.redirecting,
        returnTo: accountReturnUrl.value,
      }
    : null),
  select: selectInstallation,
  add: addInstallation,
  accountSettings: openAccountSettings,
  returnToWorkspace: (destination: string, keyboard: boolean) => {
    if (installation.value)
      void navigateInstallation(installation.value, destination, keyboard)
  },
  signOut,
})

onMounted(async () => {
  // The public privacy policy never needs or reveals the account session.
  if (privacyPage)
    return

  const url = new URL(window.location.href)
  pruneBeaconOAuthReturns()
  // OAuth callbacks return to the beacon root. Restore this tab's explicit
  // account or installation page before the session chooses an installation.
  try {
    const returnId = url.pathname === '/' ? url.searchParams.get(beaconOAuthReturnParam) : null
    if (returnId !== null) {
      url.searchParams.delete(beaconOAuthReturnParam)
      window.history.replaceState(window.history.state, '', url.href)
    }

    const destination = takeBeaconOAuthReturn(returnId)
    if (destination) {
      const target = new URL(destination, beaconOrigin)
      const returningToLogin = installationSubdomains && centralAccount && target.pathname === '/' && target.searchParams.has('return_to')
      const allowedPath = destination === '/claim' || /^\/authorize(?:\?|$)/.test(destination) || /^\/plugins\/oauth\/callback(?:\?|$)/.test(destination) || /^\/installations\/[\w-]+\//.test(destination) || returningToLogin
      if (target.origin === beaconOrigin && !target.username && !target.password && allowedPath) {
        target.searchParams.delete('sign_in_error')
        const signInError = url.searchParams.get('sign_in_error')
        if (signInError)
          target.searchParams.set('sign_in_error', signInError)
        redirect(target.href)
        return
      }
    }
  }
  catch {}

  await loadSession()
  if (centralAccount && accountPage && url.searchParams.get('confirm_identity') === '1' && session.value?.authenticated)
    openIdentityConfirmation('Confirm identity before continuing')
  const signInError = url.searchParams.get('sign_in_error')
  const oauthErrors: Record<string, string> = {
    oauth: 'Sign-in was cancelled or could not be verified. Try another method.',
    oauth_link_required: 'A Cairn account already uses this email. Sign in with an email code, then link Google or GitHub from Sign-in methods.',
    oauth_proof: 'Confirm your identity with an email code or passkey before linking a sign-in method. Then try linking again.',
    oauth_unavailable: 'Sign-in provider unavailable. Please try again or use another sign-in method.',
  }
  if (signInError && Object.hasOwn(oauthErrors, signInError)) {
    if (signInError === 'oauth_proof' && session.value?.authenticated)
      await openMethods()
    error.value = oauthErrors[signInError]!
    url.searchParams.delete('sign_in_error')
    window.history.replaceState(window.history.state, '', url)
  }
})
</script>

<template>
  <WebUpdateNotice />
  <PrivacyPolicy v-if="privacyPage" />
  <PluginOAuthCallback v-else-if="session?.authenticated && pluginCallbackPage" :parameters="pluginCallbackParameters" />
  <Authorize
    v-else-if="session?.authenticated && authorizePage"
    :email="session.account?.email || ''"
    :current-installation-id="rememberedInstallation(session.account?.id)"
  />
  <div v-else-if="session?.authenticated && installation" class="flex h-dvh min-h-0 flex-col bg-canvas text-ink">
    <!-- The workspace sidebar holds the installation. While an update is required the workspace is
         unavailable, so this bar keeps the installation, its settings and the account. -->
    <header v-if="installation.updateRequired || state.protocolError" class="flex shrink-0 items-center gap-3 border-b border-line px-4 py-2 text-sm phone:gap-2 phone:px-3" aria-label="Current installation">
      <VirtualSelect
        v-if="session.installations.length > 1"
        :model-value="installation.id"
        label="Current installation"
        :options="installationOptions"
        :disabled="busy || methodBusy || state.redirecting"
        compact
        hide-label
        action-label="Add an installation"
        class="min-w-0! max-w-80! flex-1"
        @update:model-value="selectInstallation"
        @action="addInstallation"
      />
      <span v-else class="min-w-0 truncate font-semibold" :title="installation.name">{{ installation.name }}</span>
      <span class="ml-auto flex shrink-0 items-center gap-2 text-xs text-muted" :title="`${installationStatus(installation)} · ${state.transportRoute === 'direct' ? 'Direct' : 'Relay'}`">
        <span
          role="status"
          aria-label="Installation availability"
          class="flex items-center gap-1.5"
          :class="installation.updateRequired ? 'text-warning' : installation.online ? 'text-success' : 'text-muted'"
        ><span aria-hidden="true" class="size-1.5 shrink-0 rounded-full bg-current" :class="session.installations.length > 1 ? 'phone:hidden' : ''" /><span class="phone:sr-only">{{ installationStatus(installation) }}</span></span>
        <span aria-hidden="true" class="h-3 w-px bg-line phone:hidden" />
        <span
          role="status"
          aria-label="Connection route"
          :data-transport-route="state.transportRoute"
          class="text-xs text-muted"
        >{{ state.transportRoute === 'direct' ? 'Direct' : 'Relay' }}</span>
      </span>
      <UiButton
        class="size-11 p-0"
        aria-label="Installation settings"
        title="Installation settings"
        :disabled="busy || methodBusy || state.redirecting"
        @click="router.push('/settings/installation')"
      >
        <Icon :name="Settings" :size="18" />
      </UiButton>
      <AccountMenu
        :email="session.account?.email || ''"
        :disabled="busy || methodBusy || state.redirecting"
        @settings="openAccountSettings"
        @sign-out="signOut"
      />
    </header>
    <InstallationClaimCode
      v-if="claimCode || claimPending"
      ref="claimCodePanel"
      :code="claimCode"
      class="max-h-[60dvh] shrink-0 overflow-y-auto overscroll-contain border-b border-line px-4 py-3"
    >
      <UiButton
        size="small"
        class="rounded-full"
        :disabled="busy"
        @click="loadSession"
      >
        Refresh installations
      </UiButton>
      <UiButton
        size="small"
        class="rounded-full"
        :disabled="busy"
        @click="claimCode = ''"
      >
        Close
      </UiButton>
    </InstallationClaimCode>
    <UiAlert v-if="addressChanged" class="mx-4 my-2">
      This installation moved. Copy any unsent drafts before opening its new address.
      <UiButton size="small" @click="openCurrentAddress">
        Open current address
      </UiButton>
    </UiAlert>
    <UiAlert v-if="error" class="mx-4 my-2">
      {{ error }}
    </UiAlert>
    <UiAlert v-if="installation.updateRequired || state.protocolError" class="mx-4 my-2">
      {{ state.protocolError || 'Update required. This installation must finish updating before it can be used here.' }}
    </UiAlert>
    <p v-if="navigationPending" role="status" class="px-6 py-4 text-muted">
      Opening installation…
    </p>
    <App
      v-if="!navigationPending && ((!installation.updateRequired && !state.protocolError) || router.currentRoute.value.path.startsWith('/settings'))"
      :key="`${state.accountId}:${installation.id}`"
      @new-composer="showIdentityConfirmation = false"
    >
      <template v-if="installationSubdomains && centralAccount" #settings-account-action>
        <UiButton
          size="small"
          class="rounded-full"
          :disabled="busy || methodBusy || state.redirecting"
          @click="accountReturnUrl ? navigateInstallation(installation, accountReturnUrl, $event.detail === 0) : openInstallation(installation)"
        >
          Back to installation
        </UiButton>
      </template>
      <template #settings-account>
        <div class="min-w-0">
          <AccountMethods
            :email="session.account?.email || ''"
            :options="options"
            :request="accountRequest"
            :busy="busy"
            embedded
            @busy="methodBusy = $event"
            @clear-error="error = ''"
            @oauth="oauth"
            @session-updated="session = $event"
            @signed-out="accountSessionEnded"
          />
        </div>
        <section aria-label="Account security" class="min-w-0">
          <AccountSecurity
            ref="accountDevices"
            :email="session.account?.email || ''"
            :passkeys="options.passkeys"
            part="devices"
            embedded
            @confirm-identity="openIdentityConfirmation('Confirm identity before signing out other devices')"
            @signed-out="accountSessionEnded"
          />
        </section>
        <NotificationSettings embedded />
      </template>
      <template #settings-account-end>
        <PerformanceSettings :performance="performanceDiagnostics" embedded />
        <AccountSecurity
          :email="session.account?.email || ''"
          :passkeys="options.passkeys"
          part="deletion"
          embedded
          @signed-out="accountSessionEnded"
        />
      </template>
      <template #settings-installation-heading>
        <header class="flex min-w-0 flex-wrap items-center gap-x-5 gap-y-3">
          <span class="grid size-19 shrink-0 place-items-center rounded-3xl border border-line bg-surface phone:size-15 phone:rounded-[18px]"><CairnStones class="w-13 phone:w-10" /></span>
          <div class="min-w-0 flex-1 basis-52">
            <h2 class="text-[32px]! leading-tight! font-bold! tracking-[-0.03em]! wrap-anywhere outline-none phone:text-[27px]!" :aria-label="`Installation “${installation.name}”`">
              {{ installation.name }}
            </h2>
            <p class="mt-0.5 flex items-center gap-2 text-[15px] text-muted">
              <span class="size-1.75 shrink-0 rounded-full" :class="connectionTone(installation, state.transportRoute)" aria-hidden="true" />
              {{ installationSummary }}
            </p>
          </div>
          <UiButton
            v-if="installation.role === 'owner'"
            ref="renameButton"
            size="small"
            class="rounded-full"
            aria-label="Rename installation"
            :aria-expanded="editingName"
            :disabled="busy"
            @click="editingName ? closeRename() : openRename()"
          >
            Rename
          </UiButton>
          <form v-if="editingName" class="settings-card flex w-full min-w-0 flex-wrap items-end gap-2 rounded-[20px] border border-line bg-surface p-5 phone:p-4" @submit.prevent="renameInstallation">
            <label class="flex-1 basis-56">Installation name<input
              ref="nameField"
              v-model="installationName"
              required
              maxlength="100"
              :disabled="busy"
            ></label>
            <UiButton class="rounded-full" :disabled="busy" @click="closeRename">
              Cancel
            </UiButton>
            <UiButton
              type="submit"
              variant="primary"
              class="rounded-full"
              :disabled="busy"
            >
              Save installation name
            </UiButton>
          </form>
        </header>
      </template>
      <template #settings-installation>
        <SettingsSection title="General" label="General">
          <SettingsRow label="Owner" :detail="installation.role === 'owner' ? session.account?.email : 'The account that shared this installation'" />
          <SettingsRow label="Your access" :detail="installation.role === 'owner' ? 'Owner' : 'Member'" />
          <SettingsRow label="Another installation" help="Keeps other conversations and accounts apart, on a machine of its own.">
            <UiButton
              size="small"
              class="rounded-full"
              :disabled="busy"
              @click="addInstallation"
            >
              Add an installation
            </UiButton>
          </SettingsRow>
        </SettingsSection>
        <SettingsSection v-if="installationHost && installation.role === 'owner'" title="Web address" label="Web address">
          <form class="grid min-w-0 grid-cols-1 gap-3 py-5 text-sm" @submit.prevent="saveSubdomain">
            <div class="relative min-w-0">
              <label>
                Installation subdomain
                <span class="flex min-w-0 flex-wrap items-center gap-x-1.5 gap-y-1">
                  <input
                    v-model="subdomain"
                    required
                    maxlength="63"
                    autocapitalize="none"
                    autocomplete="off"
                    :spellcheck="false"
                    class="min-w-40 flex-1 basis-40"
                    :disabled="busy"
                    aria-describedby="subdomain-help"
                    @input="subdomainError = ''"
                  >
                  <span aria-hidden="true" class="font-normal wrap-anywhere text-muted">.{{ domainSuffix }}</span>
                </span>
              </label>
              <UiHelp id="subdomain-help" corner about="Installation subdomain">
                Use lowercase letters, digits and internal hyphens. Old addresses stay reserved and redirect here.
                Save any browser drafts before changing the address. They stay on the old site.
              </UiHelp>
            </div>
            <p class="text-[13px] leading-relaxed text-muted">
              Save browser drafts first: they stay on the old address.
            </p>
            <UiAlert v-if="subdomainError" class="my-0!">
              {{ subdomainError }}
            </UiAlert>
            <UiButton class="justify-self-start rounded-full" type="submit" :disabled="busy || !subdomain || subdomain === installationHost">
              Save subdomain
            </UiButton>
          </form>
        </SettingsSection>
        <InstallationSharing v-if="installation.role === 'owner'" :installation-id="installation.id" :owner-email="session.account?.email || ''" />
        <PendingInvitations @accepted="id => openInstallation({ id, name: '' })" />
      </template>
      <template #settings-sensitive>
        <SettingsSection
          title="Installation access"
          label="Installation access"
          :description="`These actions change access to ${installation.name}. Data stays on the machine.`"
          danger
        >
          <template v-if="installation.role === 'owner'">
            <SettingsRow label="Detach" detail="Access through Cairn stops. The machine can be claimed again.">
              <UiButton
                v-if="!confirmDetach"
                variant="danger-outline"
                size="small"
                class="rounded-full"
                :disabled="busy"
                @click="confirmDetach = true"
              >
                Detach installation
              </UiButton>
            </SettingsRow>
            <div v-if="confirmDetach" class="grid gap-3 pb-5 text-sm">
              <p>Detach this installation? Access through Cairn will stop. Its data stays on the machine, which can be claimed again.</p>
              <div class="flex flex-wrap gap-2">
                <UiButton
                  size="small"
                  class="rounded-full"
                  :disabled="busy"
                  @click="openIdentityConfirmation('Confirm identity before detaching this installation')"
                >
                  Confirm identity
                </UiButton>
                <UiButton
                  size="small"
                  class="rounded-full"
                  :disabled="busy"
                  @click="confirmDetach = false"
                >
                  Cancel detachment
                </UiButton>
                <UiButton
                  variant="danger"
                  size="small"
                  class="rounded-full"
                  :disabled="busy"
                  @click="detachInstallation"
                >
                  Confirm detachment
                </UiButton>
              </div>
            </div>
            <SettingsRow label="Revoke and forget" detail="Its credentials and shared access stop working for good.">
              <UiButton
                v-if="!confirmForget"
                variant="danger-outline"
                size="small"
                class="rounded-full"
                :disabled="busy"
                @click="confirmForget = true"
              >
                Revoke and forget installation
              </UiButton>
            </SettingsRow>
            <div v-if="confirmForget" class="grid gap-3 pb-5 text-sm">
              <p>Revoke this installation permanently? Its credentials and shared access will stop working. Claim the machine again to return.</p>
              <p>Its data stays on the machine.</p>
              <div class="flex flex-wrap gap-2">
                <UiButton
                  size="small"
                  class="rounded-full"
                  :disabled="busy"
                  @click="openIdentityConfirmation('Confirm identity before revoking this installation')"
                >
                  Confirm identity
                </UiButton>
                <UiButton
                  size="small"
                  class="rounded-full"
                  :disabled="busy"
                  @click="confirmForget = false"
                >
                  Cancel revocation
                </UiButton>
                <UiButton
                  variant="danger"
                  size="small"
                  class="rounded-full"
                  :disabled="busy"
                  @click="forgetInstallation"
                >
                  Confirm revocation
                </UiButton>
              </div>
            </div>
          </template>
          <template v-else>
            <SettingsRow label="Leave" detail="You lose access to its agents and conversations.">
              <UiButton
                v-if="!confirmLeave"
                variant="danger-outline"
                size="small"
                class="rounded-full"
                :disabled="busy"
                @click="confirmLeave = true"
              >
                Leave installation
              </UiButton>
            </SettingsRow>
            <div v-if="confirmLeave" class="grid gap-3 pb-5 text-sm">
              <p>Leave this shared installation? You will need a new invitation to return.</p>
              <div class="flex flex-wrap gap-2">
                <UiButton
                  size="small"
                  class="rounded-full"
                  :disabled="busy"
                  @click="confirmLeave = false"
                >
                  Cancel leaving
                </UiButton>
                <UiButton
                  variant="danger"
                  size="small"
                  class="rounded-full"
                  :disabled="busy"
                  @click="leaveInstallation"
                >
                  Confirm leaving
                </UiButton>
              </div>
            </div>
          </template>
        </SettingsSection>
      </template>
    </App>
    <Modal v-if="showIdentityConfirmation" title="Confirm identity" @close="showIdentityConfirmation = false">
      <div class="settings-card p-6">
        <AccountSecurity
          :email="session.account?.email || ''"
          :passkeys="options.passkeys"
          confirmation-only
          :confirmation-title="confirmationTitle"
          return-label="Back to settings"
          @close="showIdentityConfirmation = false"
          @confirmed="identityConfirmed"
          @signed-out="accountSessionEnded"
        />
      </div>
    </Modal>
  </div>
  <AuthStage
    v-else
    ref="accountStage"
    split
    label="Cairn account"
    :busy="busy"
    :lit="session?.authenticated && !session.installations.length ? 1 : 3"
    :headline="session?.authenticated ? (session.installations.length ? 'Welcome back.' : 'Now, a machine.') : undefined"
    :tagline="session?.authenticated ? (session.installations.length ? 'Choose where to pick things up.' : 'Your account is the first stone. A machine is the second: it is where your agents work.') : undefined"
  >
    <template v-if="!ready">
      <div class="flex flex-col items-center py-4 text-center">
        <div v-if="busy" class="souffle-halo mb-4 size-14" aria-hidden="true">
          <span class="souffle-core grid size-9 place-items-center rounded-xl border border-line bg-surface">
            <CairnStones class="w-6" />
          </span>
        </div>
        <p v-if="busy" role="status" class="text-sm font-medium text-muted">
          Loading…
        </p>
        <UiAlert v-if="error" class="w-full text-left">
          {{ error }}
        </UiAlert>
        <UiButton v-if="!busy" class="mt-3 w-full rounded-full" @click="loadSession">
          Try again
        </UiButton>
      </div>
    </template>
    <AccountSecurity
      v-else-if="session?.authenticated && (showSecurity || showIdentityConfirmation)"
      class="settings-card"
      :email="session.account?.email || ''"
      :passkeys="options.passkeys"
      :confirmation-only="showIdentityConfirmation"
      :confirmation-title="confirmationTitle"
      :return-label="showSecurity ? 'Back to account security' : 'Back to installation'"
      @close="showIdentityConfirmation ? showIdentityConfirmation = false : showSecurity = false"
      @confirm-identity="openIdentityConfirmation('Confirm identity before signing out other devices')"
      @confirmed="identityConfirmed"
      @signed-out="accountSessionEnded"
    />
    <AccountMethods
      v-else-if="session?.authenticated && showMethods"
      :external-error="error"
      :email="session.account?.email || ''"
      :options="options"
      :request="accountRequest"
      :busy="busy"
      @busy="methodBusy = $event"
      @clear-error="error = ''"
      @oauth="oauth"
      @session-updated="session = $event"
      @signed-out="accountSessionEnded"
      @close="showMethods = false; error = ''"
    />
    <div v-else-if="session?.authenticated" ref="installationsPage" class="grid min-w-0 grid-cols-1 gap-6">
      <header>
        <h1 class="text-[25px]! leading-tight! font-bold! wrap-anywhere outline-none" tabindex="-1">
          {{ installation?.name || (session.installations.length ? 'Your installations' : 'No installations yet') }}
        </h1>
        <p class="mt-1.5 text-sm wrap-anywhere text-muted">
          You’re signed in as {{ session.account?.email }}.
        </p>
      </header>
      <UiAlert v-if="error && !signOutRefused" class="my-0!">
        {{ error }}
      </UiAlert>
      <ul v-if="session.installations.length" class="settings-card rounded-[20px] border border-line bg-surface px-5 phone:px-4">
        <SettingsRow
          v-for="item in session.installations"
          :key="item.id"
          tag="li"
          :icon="House"
          :label="item.name"
          :detail="installationStatus(item)"
        >
          <UiButton
            size="small"
            class="rounded-full"
            :aria-label="`Open ${item.name}`"
            @click="openInstallation(item)"
          >
            Open
          </UiButton>
        </SettingsRow>
      </ul>
      <div class="grid min-w-0 grid-cols-1 gap-3">
        <div v-if="!session.installations.length" class="flex min-w-0 items-center gap-1 text-sm text-muted">
          <p>Add an installation, then run the command on your Linux x86-64 machine.</p>
          <UiHelp about="adding an installation">
            Your Cairn account is ready. Choose Add an installation to get a command,
            then run it on your Linux x86-64 machine. The installation
            will appear here; choose Refresh installations once it is connected.
          </UiHelp>
        </div>
        <div class="flex flex-wrap gap-2.5">
          <UiButton
            variant="primary"
            class="flex-1 basis-48 rounded-full"
            :disabled="busy"
            @click="addInstallation"
          >
            Add an installation
          </UiButton>
          <UiButton class="flex-1 basis-48 rounded-full bg-surface" :disabled="busy" @click="loadSession">
            Refresh installations
          </UiButton>
        </div>
        <InstallationClaimCode
          v-if="claimCode || claimPending"
          ref="claimCodePanel"
          :code="claimCode"
        />
      </div>
      <PendingInvitations @accepted="id => openInstallation({ id, name: '' })" />
      <SettingsSection title="A code from a machine" description="Only approve a code displayed by a machine you control.">
        <form class="grid min-w-0 grid-cols-1 gap-3 py-5" @submit.prevent="reviewDevice">
          <div class="flex min-w-0 flex-wrap items-end gap-2">
            <label class="flex-1 basis-44">Device claim code<input
              v-model="deviceCode"
              required
              maxlength="30"
              autocomplete="off"
              :disabled="busy"
            ></label>
            <UiButton type="submit" class="rounded-full" :disabled="busy">
              Review installation
            </UiButton>
          </div>
          <div
            v-if="deviceReview"
            role="dialog"
            aria-label="Confirm installation claim"
            class="grid min-w-0 grid-cols-1 gap-3 rounded-2xl border border-line bg-inset p-4"
          >
            <p class="font-semibold wrap-anywhere">
              Claim {{ deviceReview.name }}?
            </p>
            <label>Installation fingerprint<input :value="deviceReview.fingerprint" readonly></label>
            <p class="text-[13px] leading-relaxed text-muted">
              Compare this fingerprint with cairn claim in the terminal on a machine you control.
              This machine will store your conversations, coding-agent accounts and secrets.
              Do not approve a code sent by someone else, even if they ask you to sign in.
            </p>
            <div class="flex flex-wrap justify-end gap-2">
              <UiButton class="rounded-full" :disabled="busy" @click="deviceReview = null; deviceError = ''">
                Cancel claim
              </UiButton>
              <UiButton
                variant="primary"
                class="rounded-full"
                :disabled="busy"
                @click="approveDevice"
              >
                Claim this installation
              </UiButton>
            </div>
          </div>
          <UiAlert v-if="deviceError" class="my-0!">
            {{ deviceError }}
          </UiAlert>
          <p v-if="claimStatus" role="status" class="text-sm text-success">
            {{ claimStatus }}
          </p>
        </form>
      </SettingsSection>
      <div class="flex flex-wrap gap-2 border-t border-line pt-5" role="group" aria-label="Your account">
        <UiButton
          size="small"
          class="rounded-full"
          :disabled="busy"
          @click="showNotifications = true"
        >
          Notifications
        </UiButton>
        <UiButton
          size="small"
          class="rounded-full"
          :disabled="busy"
          @click="showPerformance = true"
        >
          Performance diagnostics
        </UiButton>
        <UiButton
          size="small"
          class="rounded-full"
          :disabled="busy"
          data-opens="methods"
          @click="openMethods"
        >
          Sign-in methods
        </UiButton>
        <UiButton
          size="small"
          class="rounded-full"
          :disabled="busy"
          data-opens="security"
          @click="showSecurity = true"
        >
          Account security
        </UiButton>
        <UiButton
          size="small"
          class="rounded-full"
          :disabled="busy"
          @click="signOut"
        >
          <Icon :name="LogOut" :size="15" />Sign out
        </UiButton>
        <UiAlert v-if="error && signOutRefused" class="my-0! basis-full">
          {{ error }}
        </UiAlert>
      </div>
    </div>
    <EmailSignIn
      v-else
      v-model:email="email"
      v-model:busy="busy"
      v-model:error="error"
      :request="accountRequest"
      @signed-in="session = $event"
    >
      <template v-if="hasAlternativeSignIn">
        <div class="auth-divider mt-7 mb-4" aria-hidden="true">
          or
        </div>
        <div class="grid grid-cols-[repeat(auto-fit,minmax(96px,1fr))] gap-2.5">
          <UiButton
            v-if="options.google"
            class="h-12 rounded-full bg-surface"
            aria-label="Continue with Google"
            :disabled="busy"
            @click="oauth('google')"
          >
            <SocialBrandIcon provider="google" />Google
          </UiButton>
          <UiButton
            v-if="options.github"
            class="h-12 rounded-full bg-surface"
            aria-label="Continue with GitHub"
            :disabled="busy"
            @click="oauth('github')"
          >
            <SocialBrandIcon provider="github" />GitHub
          </UiButton>
          <UiButton
            v-if="options.passkeys"
            class="h-12 rounded-full bg-surface"
            aria-label="Sign in with a passkey"
            :disabled="busy"
            @click="passkey()"
          >
            <Icon :name="Fingerprint" :size="17" />Passkey
          </UiButton>
        </div>
      </template>
    </EmailSignIn>

    <template v-if="ready && !session?.authenticated" #footer>
      <a class="underline underline-offset-3 hover:text-ink" href="/privacy">Privacy Policy</a>
    </template>
  </AuthStage>
  <Modal v-if="session?.authenticated && showNotifications" title="Notifications" @close="showNotifications = false">
    <div class="p-6 phone:p-4">
      <NotificationSettings />
    </div>
  </Modal>
  <Modal v-if="session?.authenticated && showPerformance" title="Performance diagnostics" @close="showPerformance = false">
    <div class="p-6 phone:p-4">
      <PerformanceSettings :performance="performanceDiagnostics" />
    </div>
  </Modal>
</template>
