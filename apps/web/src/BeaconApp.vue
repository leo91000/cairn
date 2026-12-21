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
  formatInstallationCommand,
  INSTALLATION_INSTRUCTIONS as installationInstructions,
  installationStatus,
  signedOutSession,
} from './beacon-session'
import { startClientPerformance } from './client-performance-runtime'
import AccountMenu from './components/AccountMenu.vue'
import AccountMethods from './components/AccountMethods.vue'
import AccountSecurity from './components/AccountSecurity.vue'
import AuthStage from './components/AuthStage.vue'
import Icon from './components/Icon.vue'
import InstallationSharing from './components/InstallationSharing.vue'
import Modal from './components/Modal.vue'
import NotificationSettings from './components/NotificationSettings.vue'
import OtpCodeInput from './components/OtpCodeInput.vue'
import PendingInvitations from './components/PendingInvitations.vue'
import SocialBrandIcon from './components/SocialBrandIcon.vue'
import UiAlert from './components/UiAlert.vue'
import UiButton from './components/UiButton.vue'
import VirtualSelect from './components/VirtualSelect.vue'
import WebUpdateNotice from './components/WebUpdateNotice.vue'
import { restoreInstallationDrafts, transferInstallationDrafts, transferParameter } from './draft-transfer'
import { resetFilView } from './fil-view'
import {
  KeyRound,
  Mail,
  Pencil,
  Settings,
} from './icons'
import { installationKey } from './installation-context'
import { focusAfterAsyncAction } from './navigation-focus'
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
const confirmationTitle = ref('')
const showNotifications = ref(false)
const showPerformance = ref(false)
const ready = ref(false)
const navigationPending = ref(false)
const email = ref('')
const code = ref('')
const challenge = ref('')
const resendCooldown = ref(0)
let resendTimer: ReturnType<typeof setTimeout> | undefined
let resendAvailableAt = 0

function stopResendTimer() {
  clearTimeout(resendTimer)
  resendTimer = undefined
  resendAvailableAt = 0
  resendCooldown.value = 0
}

function tickResendCooldown() {
  const remaining = resendAvailableAt - Date.now()
  if (remaining <= 0) {
    stopResendTimer()
    return
  }

  resendCooldown.value = Math.ceil(remaining / 1000)
  resendTimer = setTimeout(tickResendCooldown, Math.min(remaining, 1000))
}

function startResendCooldown() {
  stopResendTimer()
  resendAvailableAt = Date.now() + 30_000
  tickResendCooldown()
}

onScopeDispose(stopResendTimer)

const hasAlternativeSignIn = computed(() => options.value.passkeys || options.value.google || options.value.github)
const hasBothOAuthProviders = computed(() => options.value.google && options.value.github)
const busy = ref(false)
const methodBusy = ref(false)
const error = ref('')
const claimCode = ref('')
const claimPending = ref(false)
const installationCommandField = ref<HTMLTextAreaElement>()
const installationCommand = computed(() => formatInstallationCommand(claimCode.value))
const showSharing = ref(false)
const showInvitations = ref(false)
const confirmLeave = ref(false)
const invitationsPage = new URLSearchParams(window.location.search).has('invitations')
const editingName = ref(false)
const installationName = ref('')
const subdomain = ref(installationHost)
const subdomainError = ref('')
const addressChanged = ref(false)
const domainSuffix = new URL(beaconOrigin).host
const deviceCode = ref('')
const deviceReview = ref<DeviceReview | null>(null)
const claimStatus = ref('')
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

let availabilityFailures = 0
watch(session, (value) => {
  availabilityFailures = 0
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
    redirect(accountSettingsUrl(installationHost, false, state.accountId, state.installationId, keyboard))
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

async function submit() {
  if (busy.value || (challenge.value && !/^\d{8}$/.test(code.value)))
    return

  busy.value = true
  error.value = ''
  try {
    if (challenge.value) {
      session.value = await accountRequest('verify', { challenge: challenge.value, code: code.value })
      code.value = ''
      challenge.value = ''
      stopResendTimer()
    }
    else {
      analytics.track('sign_in_started', { method: 'email' })
      const value = await accountRequest('email-code', { email: email.value })
      challenge.value = value.challenge
      startResendCooldown()
    }
  }
  catch (cause) {
    error.value = cause instanceof Error ? cause.message : 'Unable to reach Cairn. Please try again.'
  }
  finally {
    busy.value = false
  }
}

async function resendCode() {
  if (busy.value || resendCooldown.value > 0 || !email.value)
    return
  busy.value = true
  error.value = ''
  try {
    const value = await accountRequest('email-code', { email: email.value })
    challenge.value = value.challenge
    startResendCooldown()
  }
  catch (cause) {
    error.value = cause instanceof Error ? cause.message : 'Unable to reach Cairn. Please try again.'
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
    confirmDetach.value = false
    confirmForget.value = false
    state.installationId = ''
    email.value = ''
    code.value = ''
    challenge.value = ''
    if (leavingInstallation)
      window.location.assign(`${beaconOrigin}/`)
  }
  catch (cause) {
    error.value = cause instanceof Error ? cause.message : 'Unable to sign out. Please try again.'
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
    challenge.value = ''
    code.value = ''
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
  error.value = ''
  claimStatus.value = ''
  deviceReview.value = null
  try {
    const value = await installationRequest('device-claim/preview', { code: deviceCode.value })
    deviceReview.value = { ...value, code: deviceCode.value }
  }
  catch (cause) {
    error.value = cause instanceof Error ? cause.message : 'Unable to review the installation.'
  }
  finally {
    busy.value = false
  }
}

async function approveDevice() {
  if (!deviceReview.value)
    return
  busy.value = true
  error.value = ''
  claimStatus.value = ''
  try {
    await installationRequest('device-claim', { code: deviceReview.value.code, confirmation: deviceReview.value.confirmation })
    deviceCode.value = ''
    deviceReview.value = null
    claimStatus.value = 'Installation approved. Finish cairn claim, then restart your manager and refresh installations.'
  }
  catch (cause) {
    error.value = cause instanceof Error ? cause.message : 'Unable to claim the installation.'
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
    focusAfterAsyncAction(document, opener, installationCommandField.value)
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

async function renameInstallation() {
  if (!installation.value || busy.value)
    return
  busy.value = true
  error.value = ''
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
    editingName.value = false
  }
  catch (cause) {
    error.value = cause instanceof Error ? cause.message : 'Unable to rename this installation.'
  }
  finally {
    busy.value = false
  }
}

let availabilityTimer: ReturnType<typeof setTimeout> | undefined
let availabilityRequest: AbortController | undefined
let availabilityStopped = false

async function refreshAvailability() {
  clearTimeout(availabilityTimer)
  if (availabilityStopped || !session.value?.authenticated || document.hidden || state.redirecting || state.signingOut)
    return
  availabilityRequest?.abort()
  const controller = new AbortController()
  availabilityRequest = controller
  const current = session.value
  let timedOut = false
  const deadline = setTimeout(() => {
    timedOut = true
    controller.abort()
  }, 10_000)
  try {
    const response = await fetch('/api/installations', { credentials: 'same-origin', signal: controller.signal })
    if (controller.signal.aborted)
      return
    if (response.status === 401 && session.value === current && !availabilityStopped) {
      availabilityStopped = true
      endUnauthenticatedBeaconSession()
      redirect(window.location.href)
      return
    }

    if (installationHost && response.status === 410 && session.value === current) {
      addressChanged.value = true
      return
    }

    if (!response.ok)
      throw new Error('Installation status unavailable')
    const statuses = await response.json() as AccountSession['installations']
    if (controller.signal.aborted || session.value !== current || availabilityStopped)
      return
    addressChanged.value = false
    for (const item of current.installations) {
      const status = statuses.find(status => status.id === item.id)
      if (status?.slug && status.slug !== item.slug) {
        // Account pages stay on Beacon and still have the old slug in their route.
        if (item.id === state.installationId)
          addressChanged.value = true
        else
          item.slug = status.slug
      }

      item.online = status?.online ?? false
      item.updateRequired = status?.updateRequired ?? false
    }

    const currentInstallation = current.installations.find(item => item.id === state.installationId)
    state.installationOnline = currentInstallation?.online
    state.installationUpdateRequired = currentInstallation?.updateRequired ?? false

    availabilityFailures = 0
  }
  catch {
    if (availabilityRequest !== controller || (controller.signal.aborted && !timedOut) || session.value !== current)
      return
    // A single lost Beacon poll says nothing about a working direct channel.
    availabilityFailures++
    if (availabilityFailures >= 2) {
      for (const item of current.installations)
        item.online = false
      state.installationOnline = false
    }
  }
  finally {
    clearTimeout(deadline)
    if (availabilityRequest === controller) {
      availabilityRequest = undefined
      if (!availabilityStopped && (!controller.signal.aborted || timedOut) && !state.signingOut && session.value?.authenticated)
        availabilityTimer = setTimeout(refreshAvailability, Math.min(15000, 3000 * 2 ** Math.min(availabilityFailures, 3)))
    }
  }
}

watch(() => [session.value?.authenticated, state.signingOut, state.redirecting], () => {
  if (state.signingOut || state.redirecting || !session.value?.authenticated)
    availabilityRequest?.abort()
  void refreshAvailability()
}, { flush: 'sync' })

function visibleAvailability() {
  if (!document.hidden)
    void refreshAvailability()
}

document.addEventListener('visibilitychange', visibleAvailability)
onScopeDispose(() => {
  availabilityStopped = true
  availabilityRequest?.abort()
  clearTimeout(availabilityTimer)
  document.removeEventListener('visibilitychange', visibleAvailability)
})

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

function changeEmail() {
  challenge.value = ''
  code.value = ''
  error.value = ''
  stopResendTimer()
}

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
      <span class="ml-auto flex shrink-0 items-center gap-2 text-xs text-muted" :title="`${installationStatus(installation)} · ${state.transportRoute === 'direct' ? 'Direct' : 'Relais'}`">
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
        >{{ state.transportRoute === 'direct' ? 'Direct' : 'Relais' }}</span>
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
    <div v-if="claimCode || claimPending" class="grid gap-3 border-b border-line px-4 py-3">
      <label>Installation command<textarea
        ref="installationCommandField"
        :value="claimCode ? installationCommand : ''"
        placeholder="Generating installation command…"
        readonly
        autocomplete="off"
        rows="4"
        spellcheck="false"
        class="w-full font-mono text-xs"
      /></label>
      <label v-if="claimCode">Installation claim code<input :value="claimCode" readonly autocomplete="off"></label>
      <p v-if="claimCode" class="text-sm text-muted">
        {{ installationInstructions }}
      </p>
      <UiButton
        v-if="claimCode"
        size="small"
        :disabled="busy"
        @click="loadSession"
      >
        Refresh installations
      </UiButton>
      <UiButton
        v-if="claimCode"
        size="small"
        :disabled="busy"
        @click="claimCode = ''"
      >
        Close
      </UiButton>
    </div>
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
      {{ state.protocolError || 'Mise à jour nécessaire. This installation must finish updating before it can be used here.' }}
    </UiAlert>
    <p v-if="navigationPending" role="status" class="px-6 py-4 text-muted">
      Opening installation…
    </p>
    <App
      v-if="!navigationPending && ((!installation.updateRequired && !state.protocolError) || router.currentRoute.value.path.startsWith('/settings'))"
      :key="`${state.accountId}:${installation.id}`"
      @new-composer="showIdentityConfirmation = false"
    >
      <template #settings-account>
        <UiButton
          v-if="installationSubdomains && centralAccount"
          size="small"
          :disabled="busy || methodBusy || state.redirecting"
          @click="accountReturnUrl ? navigateInstallation(installation, accountReturnUrl, $event.detail === 0) : openInstallation(installation)"
        >
          Back to installation
        </UiButton>
        <section aria-label="Profile" class="border-b border-line py-6">
          <h2>Profile</h2>
          <p class="mt-3 break-all text-muted">
            {{ session.account?.email }}
          </p>
        </section>
        <section aria-label="Notifications" class="border-b border-line py-6">
          <h2 class="mb-4">
            Notifications
          </h2>
          <NotificationSettings />
        </section>
        <div class="border-b border-line py-6">
          <PerformanceSettings :performance="performanceDiagnostics" />
        </div>
        <div class="border-b border-line py-6">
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
        <section aria-label="Account security" class="border-b border-line py-6">
          <AccountSecurity
            :email="session.account?.email || ''"
            :passkeys="options.passkeys"
            embedded
            @confirm-identity="openIdentityConfirmation('Confirm identity before revoking other devices')"
            @signed-out="accountSessionEnded"
          />
        </section>
      </template>
      <template #settings-installation>
        <section aria-label="General" class="border-b border-line py-6">
          <h2>General</h2>
          <dl class="mt-4 grid grid-cols-[auto_minmax(0,1fr)] gap-x-5 gap-y-3 text-sm">
            <dt class="text-muted">
              Name
            </dt><dd class="break-words">
              {{ installation.name }}
            </dd>
            <dt class="text-muted">
              Owner
            </dt>
            <dd class="break-all">
              {{ installation.role === 'owner' ? session.account?.email : 'The account that shared this installation' }}
            </dd>
            <dt class="text-muted">
              Your access
            </dt><dd>{{ installation.role === 'owner' ? 'Owner' : 'Member' }}</dd>
          </dl>
          <div class="mt-5 flex flex-wrap gap-3">
            <UiButton
              v-if="installation.role === 'owner'"
              size="small"
              :disabled="busy"
              @click="editingName = !editingName; installationName = installation.name"
            >
              Rename installation
            </UiButton>
            <UiButton size="small" :disabled="busy" @click="addInstallation">
              Add an installation
            </UiButton>
          </div>
          <form v-if="editingName" class="mt-5 flex flex-wrap items-end gap-3" @submit.prevent="renameInstallation">
            <label>Installation name<input
              v-model="installationName"
              required
              maxlength="100"
              :disabled="busy"
            ></label>
            <UiButton type="submit" :disabled="busy">
              Save installation name
            </UiButton>
            <UiButton :disabled="busy" @click="editingName = false">
              Cancel
            </UiButton>
          </form>
        </section>
        <section v-if="installationHost && installation.role === 'owner'" aria-label="Web address" class="border-b border-line py-6">
          <h2>Web address</h2>
          <form class="mt-4 grid gap-3 text-sm" @submit.prevent="saveSubdomain">
            <label>
              Installation subdomain
              <span class="mt-1 flex items-center gap-1">
                <input
                  v-model="subdomain"
                  required
                  maxlength="63"
                  autocapitalize="none"
                  autocomplete="off"
                  :spellcheck="false"
                  class="min-w-0 max-w-sm"
                  :disabled="busy"
                  aria-describedby="subdomain-help"
                  @input="subdomainError = ''"
                >
                <span aria-hidden="true" class="text-muted">.{{ domainSuffix }}</span>
              </span>
            </label>
            <p id="subdomain-help" class="max-w-prose text-muted">
              Use lowercase letters, digits and internal hyphens. Old addresses stay reserved and redirect here.
              Save any browser drafts before changing the address. They stay on the old site.
            </p>
            <UiAlert v-if="subdomainError">
              {{ subdomainError }}
            </UiAlert>
            <UiButton class="justify-self-start" type="submit" :disabled="busy || !subdomain || subdomain === installationHost">
              Save subdomain
            </UiButton>
          </form>
        </section>
        <section aria-label="Members and invitations" class="border-b border-line py-6">
          <h2 class="mb-4">
            Members &amp; invitations
          </h2>
          <div class="flex flex-wrap gap-3">
            <UiButton
              v-if="installation.role === 'owner'"
              size="small"
              :disabled="busy"
              @click="showSharing = !showSharing"
            >
              Share installation
            </UiButton>
            <UiButton size="small" :disabled="busy" @click="showInvitations = !showInvitations">
              Invitations
            </UiButton>
          </div>
          <InstallationSharing v-if="showSharing && installation.role === 'owner'" :installation-id="installation.id" @close="showSharing = false" />
          <PendingInvitations v-if="showInvitations" @accepted="id => openInstallation({ id, name: '' })" />
        </section>
      </template>
      <template #settings-installation-heading>
        <h2 class="text-xl font-heading break-words">
          Installation “{{ installation.name }}”
        </h2>
      </template>
      <template #settings-sensitive>
        <section aria-label="Installation access" class="rounded-xl border border-danger/30 bg-danger-surface p-5">
          <h2 class="text-danger">
            Installation access
          </h2>
          <p class="my-4 text-sm text-muted">
            These actions change access to {{ installation.name }}. Data stays on the machine.
          </p>
          <div class="flex flex-wrap gap-3">
            <template v-if="installation.role === 'owner'">
              <UiButton variant="danger-outline" :disabled="busy" @click="confirmDetach = true">
                Detach installation
              </UiButton>
              <UiButton variant="danger-outline" :disabled="busy" @click="confirmForget = true">
                Revoke and forget installation
              </UiButton>
            </template>
            <UiButton
              v-else
              variant="danger-outline"
              :disabled="busy"
              @click="confirmLeave = true"
            >
              Leave installation
            </UiButton>
          </div>
          <div v-if="confirmLeave" class="grid gap-3 border-b border-line px-4 py-3">
            <p>Leave this shared installation? You will need a new invitation to return.</p>
            <UiButton variant="danger" :disabled="busy" @click="leaveInstallation">
              Confirm leaving
            </UiButton>
            <UiButton :disabled="busy" @click="confirmLeave = false">
              Cancel leaving
            </UiButton>
          </div>
          <div v-if="confirmDetach" class="grid gap-3 border-b border-line px-4 py-3">
            <p>Detach this installation? Access through Cairn will stop. Its data stays on the machine, which can be claimed again.</p>
            <UiButton :disabled="busy" @click="openIdentityConfirmation('Confirm identity before detaching this installation')">
              Confirm identity
            </UiButton>
            <UiButton variant="danger" :disabled="busy" @click="detachInstallation">
              Confirm detachment
            </UiButton>
            <UiButton :disabled="busy" @click="confirmDetach = false">
              Cancel detachment
            </UiButton>
          </div>
          <div v-if="confirmForget" class="grid gap-3 border-b border-line px-4 py-3">
            <p>Revoke this installation permanently? Its credentials and shared access will stop working. Claim the machine again to return.</p>
            <p>Its data stays on the machine.</p>
            <UiButton :disabled="busy" @click="openIdentityConfirmation('Confirm identity before revoking this installation')">
              Confirm identity
            </UiButton>
            <UiButton variant="danger" :disabled="busy" @click="forgetInstallation">
              Confirm revocation
            </UiButton>
            <UiButton :disabled="busy" @click="confirmForget = false">
              Cancel revocation
            </UiButton>
          </div>
        </section>
      </template>
    </App>
    <Modal v-if="showIdentityConfirmation" title="Confirm identity" @close="showIdentityConfirmation = false">
      <div class="p-6">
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
  <AuthStage v-else label="Cairn account" :busy="busy">
    <template v-if="!ready">
      <div class="flex flex-col items-center py-4 text-center">
        <div v-if="busy" class="souffle-halo mb-4 size-14" aria-hidden="true">
          <span class="souffle-core grid size-9 place-items-center rounded-xl border border-line bg-surface">
            <img class="cairn-mark-light size-5.5" src="/brand/cairn-symbol.svg" alt="">
            <img class="cairn-mark-dark size-5.5" src="/brand/cairn-symbol-dark.svg" alt="">
          </span>
        </div>
        <p v-if="busy" role="status" class="text-sm font-medium text-muted">
          Loading…
        </p>
        <UiAlert v-if="error" class="w-full text-left">
          {{ error }}
        </UiAlert>
        <UiButton v-if="!busy" class="mt-3 w-full" @click="loadSession">
          Try again
        </UiButton>
      </div>
    </template>
    <AccountSecurity
      v-else-if="session?.authenticated && (showSecurity || showIdentityConfirmation)"
      :email="session.account?.email || ''"
      :passkeys="options.passkeys"
      :confirmation-only="showIdentityConfirmation"
      :confirmation-title="confirmationTitle"
      :return-label="showSecurity ? 'Back to account security' : 'Back to installation'"
      @close="showIdentityConfirmation ? showIdentityConfirmation = false : showSecurity = false"
      @confirm-identity="openIdentityConfirmation('Confirm identity before revoking other devices')"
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
      @close="showMethods = false; changeEmail()"
    />
    <template v-else-if="session?.authenticated">
      <h1 class="font-heading text-2xl mb-3">
        {{ installation?.name || (session.installations.length ? 'Your installations' : 'No installations yet') }}
      </h1>
      <p class="text-muted mb-5 wrap-anywhere">
        You’re signed in as {{ session.account?.email }}.
      </p>
      <PendingInvitations @accepted="id => openInstallation({ id, name: '' })" />
      <div>
        <p v-if="!session.installations.length" class="text-muted mb-6 text-sm">
          Your Cairn account is ready. Choose Add an installation to get a command,
          then run it on your Linux x86-64 machine. The installation
          will appear here; choose Refresh installations once it is connected.
        </p>
        <div class="grid gap-2.5 mb-6">
          <UiButton
            v-for="item in session.installations"
            :key="item.id"
            class="w-full"
            @click="openInstallation(item)"
          >
            {{ item.name }} · {{ installationStatus(item) }}
          </UiButton>
          <UiButton
            variant="primary"
            class="w-full"
            :disabled="busy"
            @click="addInstallation"
          >
            Add an installation
          </UiButton>
          <UiButton class="w-full" :disabled="busy" @click="loadSession">
            Refresh installations
          </UiButton>
        </div>
        <form class="grid gap-3 mb-6 border-t border-line pt-5" @submit.prevent="reviewDevice">
          <label>Device claim code<input
            v-model="deviceCode"
            required
            maxlength="30"
            autocomplete="off"
            :disabled="busy"
          ></label>
          <p class="text-xs text-muted">
            Only approve a code displayed by a machine you control.
          </p>
          <UiButton type="submit" class="w-full" :disabled="busy">
            Review installation
          </UiButton>
          <div
            v-if="deviceReview"
            role="dialog"
            aria-label="Confirm installation claim"
            class="grid gap-3 rounded-xl border border-line bg-inset p-4"
          >
            <p class="font-semibold">
              Claim {{ deviceReview.name }}?
            </p>
            <label>Installation fingerprint<input :value="deviceReview.fingerprint" readonly></label>
            <p class="text-xs text-muted">
              Compare this fingerprint with cairn claim in the terminal on a machine you control.
              This machine will store your conversations, coding-agent accounts and secrets.
              Do not approve a code sent by someone else, even if they ask you to sign in.
            </p>
            <UiButton variant="primary" :disabled="busy" @click="approveDevice">
              Claim this installation
            </UiButton>
            <UiButton :disabled="busy" @click="deviceReview = null">
              Cancel claim
            </UiButton>
          </div>
          <p v-if="claimStatus" role="status" class="text-sm text-success">
            {{ claimStatus }}
          </p>
        </form>
        <div v-if="claimCode || claimPending" class="grid gap-3 mb-6 rounded-xl border border-line bg-inset p-4">
          <label>Installation command<textarea
            ref="installationCommandField"
            :value="claimCode ? installationCommand : ''"
            placeholder="Generating installation command…"
            readonly
            autocomplete="off"
            rows="4"
            spellcheck="false"
            class="w-full font-mono text-xs"
          /></label>
          <label v-if="claimCode">Installation claim code<input :value="claimCode" readonly autocomplete="off"></label>
          <p v-if="claimCode" class="text-xs text-muted">
            {{ installationInstructions }}
          </p>
        </div>
      </div>
      <UiAlert v-if="error">
        {{ error }}
      </UiAlert>
      <div class="grid gap-2 border-t border-line pt-4">
        <UiButton class="w-full" :disabled="busy" @click="showNotifications = true">
          Notifications
        </UiButton>
        <UiButton class="w-full" :disabled="busy" @click="showPerformance = true">
          Performance diagnostics
        </UiButton>
        <UiButton class="w-full" :disabled="busy" @click="openMethods">
          Sign-in methods
        </UiButton>
        <UiButton class="w-full" :disabled="busy" @click="showSecurity = true">
          Account security
        </UiButton>
        <UiButton class="w-full" :disabled="busy" @click="signOut">
          Sign out
        </UiButton>
      </div>
    </template>
    <template v-else-if="!challenge">
      <h1 class="font-heading text-[23px] font-bold tracking-tight mb-1.5">
        Sign in to Cairn
      </h1>
      <p class="text-sm text-muted mb-6">
        Create your Cairn account or sign in to reach your installations and agents.
      </p>

      <div v-if="hasAlternativeSignIn" class="grid gap-2.5 mb-5">
        <UiButton
          v-if="options.passkeys"
          class="h-11 w-full rounded-[11px] border-transparent bg-soft text-accent enabled:hover:bg-soft/80"
          :disabled="busy"
          @click="passkey()"
        >
          <Icon :name="KeyRound" :size="16" />
          Sign in with a passkey
        </UiButton>
        <div
          v-if="options.google || options.github"
          class="grid gap-2.5"
          :class="hasBothOAuthProviders ? 'grid-cols-2 phone:grid-cols-1' : 'grid-cols-1'"
        >
          <UiButton
            v-if="options.google"
            class="h-11 w-full rounded-[11px] bg-surface"
            :disabled="busy"
            @click="oauth('google')"
          >
            <SocialBrandIcon provider="google" />
            <span><span v-if="hasBothOAuthProviders" class="sr-only">Continue with </span>{{ hasBothOAuthProviders ? 'Google' : 'Continue with Google' }}</span>
          </UiButton>
          <UiButton
            v-if="options.github"
            class="h-11 w-full rounded-[11px] bg-surface"
            :disabled="busy"
            @click="oauth('github')"
          >
            <SocialBrandIcon provider="github" />
            <span><span v-if="hasBothOAuthProviders" class="sr-only">Continue with </span>{{ hasBothOAuthProviders ? 'GitHub' : 'Continue with GitHub' }}</span>
          </UiButton>
        </div>
      </div>

      <div v-if="hasAlternativeSignIn" class="auth-divider mb-5" aria-hidden="true">
        or by email
      </div>

      <form class="grid gap-4" @submit.prevent="submit">
        <label>
          Email address
          <input
            v-model="email"
            type="email"
            autocomplete="email"
            placeholder="you@example.com"
            required
            maxlength="254"
            :disabled="busy"
          >
        </label>
        <UiAlert v-if="error" class="my-0!">
          {{ error }}
        </UiAlert>
        <UiButton
          type="submit"
          variant="primary"
          class="h-11 w-full rounded-[11px]"
          :disabled="busy"
        >
          {{ busy ? 'Please wait…' : 'Send code' }}
        </UiButton>
      </form>
    </template>
    <template v-else>
      <span class="mb-4 grid size-10.5 place-items-center rounded-xl bg-soft text-accent" aria-hidden="true">
        <Icon :name="Mail" :size="18" />
      </span>
      <h1 class="font-heading text-[23px] font-bold tracking-tight mb-1.5">
        Check your email
      </h1>
      <p class="text-sm text-muted mb-3">
        Enter the 8-digit code sent to:
      </p>
      <button
        type="button"
        class="mb-5 inline-flex max-w-full items-center gap-2 rounded-full border border-line bg-inset px-3 py-1.5 text-xs font-medium text-ink transition-colors hover:bg-hover disabled:opacity-50"
        :aria-label="`Change email address (${email})`"
        :disabled="busy"
        @click="changeEmail"
      >
        <span class="truncate">{{ email }}</span>
        <Icon :name="Pencil" :size="12" class="shrink-0 text-muted" />
      </button>

      <form class="grid gap-4" @submit.prevent="submit">
        <OtpCodeInput
          v-model="code"
          label="Email code"
          :length="8"
          :disabled="busy"
        />
        <p class="-mt-2 text-xs text-subtle">
          Codes are valid for up to 10 minutes after sending. Cairn sends a new code after the previous one expires.
        </p>
        <UiAlert v-if="error" class="my-0!">
          {{ error }}
        </UiAlert>
        <UiButton
          type="submit"
          variant="primary"
          class="h-11 w-full rounded-[11px]"
          :disabled="busy || !/^\d{8}$/.test(code)"
        >
          {{ busy ? 'Please wait…' : 'Sign in' }}
        </UiButton>
      </form>

      <div class="mt-4 flex flex-wrap items-center justify-between gap-2 text-xs text-muted">
        <button
          type="button"
          class="font-medium transition-colors enabled:text-ink enabled:hover:text-accent disabled:opacity-60"
          :disabled="busy || resendCooldown > 0"
          @click="resendCode"
        >
          {{ resendCooldown > 0 ? `Try again in ${resendCooldown}s` : 'Request a code' }}
        </button>
        <button
          type="button"
          class="font-semibold text-accent hover:underline"
          :disabled="busy"
          @click="changeEmail"
        >
          Use another email
        </button>
      </div>
    </template>

    <template v-if="ready && !session?.authenticated" #footer>
      <div class="flex flex-wrap items-center justify-center gap-x-2.5 gap-y-1">
        <a class="underline underline-offset-3 hover:text-ink" href="/privacy">Privacy Policy</a>
        <span aria-hidden="true">·</span>
        <span>Your agents keep running on your installations.</span>
      </div>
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
