import type {
  Account,
  Accounts,
  AccountStatus,
  Provider,
  SignIn,
  UsageWindow,
} from '../../../packages/contracts/accounts'
import type { AccountMutationOutput } from '../../../packages/contracts/generated/typescript/AccountMutationOutput'
import type { IconName } from './icons'
import {
  computed,
  nextTick,
  onBeforeUnmount,
  onMounted,
  ref,
} from 'vue'
import { providers } from '../../../packages/contracts/accounts'
import { cancelCodingAgentAccountSignIn } from '../../../packages/contracts/generated/cancelCodingAgentAccountSignIn'
import { connectCodingAgentAccount } from '../../../packages/contracts/generated/connectCodingAgentAccount'
import { deleteCodingAgentAccount } from '../../../packages/contracts/generated/deleteCodingAgentAccount'
import { listCodingAgentAccounts } from '../../../packages/contracts/generated/listCodingAgentAccounts'
import { orderCodingAgentAccounts } from '../../../packages/contracts/generated/orderCodingAgentAccounts'
import { reconnectCodingAgentAccount } from '../../../packages/contracts/generated/reconnectCodingAgentAccount'
import { refreshCodingAgentAccounts } from '../../../packages/contracts/generated/refreshCodingAgentAccounts'
import { replaceCodingAgentAccount } from '../../../packages/contracts/generated/replaceCodingAgentAccount'
import { replaceCodingAgentAccountKey } from '../../../packages/contracts/generated/replaceCodingAgentAccountKey'
import { submitCodingAgentAccountCode } from '../../../packages/contracts/generated/submitCodingAgentAccountCode'
import { analytics } from './analytics'
import { api, notify } from './api'
import { grokBuild } from './engine-cards'
import {
  BrandClaude,
  BrandGemini,
  BrandOpenAI,
  BrandOpenCode,
  Cable,
} from './icons'
import { keepFocusOn } from './navigation-focus'

/** Each coding agent's brand mark and colors. */
export const brands: Record<Provider, {
  icon: IconName
  text: string
  tile: string
  chosen: string
}> = {
  codex: {
    icon: BrandOpenAI,
    text: 'text-ink',
    tile: 'bg-ink text-canvas',
    chosen: 'border-accent bg-accent/8 shadow-[0_0_0_1px_var(--color-accent)]',
  },
  claude: {
    icon: BrandClaude,
    text: 'text-claude',
    tile: 'bg-claude text-white',
    chosen: 'border-claude bg-claude/8 shadow-[0_0_0_1px_var(--color-claude)]',
  },
  opencode: {
    icon: BrandOpenCode,
    text: 'text-ink',
    tile: 'bg-ink text-canvas',
    chosen: 'border-accent bg-accent/8 shadow-[0_0_0_1px_var(--color-accent)]',
  },
  antigravity: {
    icon: BrandGemini,
    text: 'text-gemini',
    tile: 'bg-gemini text-white',
    chosen: 'border-gemini bg-gemini/8 shadow-[0_0_0_1px_var(--color-gemini)]',
  },
  acp: {
    icon: Cable,
    text: 'text-ink',
    tile: 'bg-ink text-canvas',
    chosen: 'border-accent bg-accent/8 shadow-[0_0_0_1px_var(--color-accent)]',
  },
}

/** The model provider of an Antigravity account signed in with a Google account. */
export const googleAccount = 'google'

/** Shown beside the Google account choice: what Google's Antigravity terms still limit. */
export const antigravityTermsNotice = 'Google’s Antigravity terms let Cairn run Antigravity with your own Google account. Keep the account to yourself: the terms forbid sharing one account’s access between several people.'

/** How an account connects: a provider key or credentials, or a sign-in on the vendor's page. */
export function connectsWithKey(provider: Provider, modelProvider: string | null | undefined) {
  if (provider === 'acp')
    return modelProvider != null && modelProvider !== grokBuild
  const { connection } = providers[provider]
  if (connection === 'choice')
    return !!modelProvider && modelProvider !== googleAccount
  return connection === 'apiKey'
}

/** What reconnecting this account does: replace its key, or sign in again. */
export function reconnectLabel(account: Pick<Account, 'provider' | 'modelProvider' | 'state'>) {
  if (connectsWithKey(account.provider, account.modelProvider))
    return account.provider === 'antigravity' && account.modelProvider === 'google-cloud' ? 'Replace credentials' : 'Replace API key'
  return account.state === 'pending' ? 'Sign in' : 'Reconnect'
}

/** The project a Google Cloud credentials file names, if any. */
export function credentialsProject(credentials: string) {
  try {
    const value = JSON.parse(credentials) as Record<string, unknown>
    const project = value?.project_id ?? value?.quota_project_id
    return typeof project === 'string' ? project : ''
  }
  catch {
    return ''
  }
}

/**
 * The key Antigravity stores for Google Cloud: the credentials file (service account or
 * `authorized_user`) with its project and region. Empty fields keep the file's project and
 * the `global` region.
 */
export function googleCloudKey(input: { credentials: string, project: string, location: string }) {
  let credentials: unknown
  try {
    credentials = JSON.parse(input.credentials)
  }
  catch {
    throw new Error('Paste the credentials JSON file from Google Cloud.')
  }

  if (!credentials || typeof credentials !== 'object' || Array.isArray(credentials))
    throw new Error('Paste the credentials JSON file from Google Cloud.')

  const project = input.project.trim()
  const location = input.location.trim()
  if (!project && !credentialsProject(input.credentials))
    throw new Error('Enter the Google Cloud project: the credentials file does not name one.')

  return JSON.stringify({
    credentials,
    ...(project ? { project } : {}),
    ...(location ? { location } : {}),
  })
}

/** Short status shown beside an account. Ready accounts need no label. */
export const statusLabels: Record<AccountStatus, string> = {
  signIn: 'Finish sign-in',
  reconnect: 'Reconnect',
  paused: 'Paused',
  unavailable: 'Usage unavailable',
  waiting: 'Waiting for reset',
  full: 'All slots busy',
  next: 'Next up',
  low: 'Low',
  ready: '',
}
export const statusTones: Record<AccountStatus, 'accent' | 'warning' | 'muted' | 'attention'> = {
  signIn: 'attention',
  reconnect: 'attention',
  paused: 'muted',
  unavailable: 'muted',
  waiting: 'muted',
  full: 'muted',
  next: 'accent',
  low: 'warning',
  ready: 'muted',
}

/** "5 h" and "Week" beside the bars; model windows keep their label. */
export function windowName(window: UsageWindow) {
  if (window.models.length)
    return window.label
  if (window.durationMins === 10080)
    return 'Week'
  if (window.durationMins && window.durationMins % 60 === 0 && window.durationMins < 1440)
    return `${window.durationMins / 60} h`
  return window.label
}

/** "in 2h 10m" within a day, then the local weekday and time. */
export function resetsIn(seconds: number | null | undefined, now = Date.now()) {
  if (!seconds)
    return ''
  const minutes = Math.ceil((seconds * 1000 - now) / 60000)
  if (minutes <= 0)
    return 'now'
  if (minutes < 60)
    return `in ${minutes}m`
  if (minutes < 1440)
    return `in ${Math.floor(minutes / 60)}h ${String(minutes % 60).padStart(2, '0')}m`
  return new Intl.DateTimeFormat(undefined, { weekday: 'short', hour: '2-digit', minute: '2-digit' }).format(seconds * 1000)
}

/** When a quota starts again. One read before that moment stays as it was until it is read again. */
export function resetLabel(seconds: number | null | undefined, now = Date.now()) {
  if (!seconds)
    return ''
  return seconds * 1000 <= now ? 'Reset time passed' : `Resets ${resetsIn(seconds, now)}`
}

function requireCompleted(result: AccountMutationOutput) {
  if (result.kind === 'humanRequired')
    throw new Error(result.message)
}

export function useAccounts() {
  const accounts = ref<Account[]>([])
  const signIn = ref<SignIn | null>(null)
  const required = ref<Provider[]>([])
  // Until one read succeeds, an empty list is not the absence of accounts.
  const loaded = ref(false)
  const busy = ref(false)
  // A list read again soon after must not wipe out why an action was refused.
  const readError = ref('')
  const actionError = ref('')
  const error = computed(() => actionError.value || readError.value)
  let timer: ReturnType<typeof setTimeout> | undefined
  let disposed = false

  function apply(value: Accounts) {
    const previous = signIn.value
    accounts.value = value.accounts
    signIn.value = value.signIn
    required.value = value.required ?? []
    loaded.value = true
    if (previous?.state === 'pending' && value.signIn?.state === 'complete') {
      const account = value.accounts.find(a => a.id === value.signIn!.accountId)
      notify(`${account?.name ?? 'Account'} connected`)
    }
  }

  let started = 0

  /** Only the latest read counts, and plans the next one: an older answer would bring back what an action changed. */
  async function poll() {
    clearTimeout(timer)
    const request = ++started
    const latest = () => request === started && !disposed
    try {
      const value = await listCodingAgentAccounts(api, {})
      if (!latest())
        return
      apply(value)
      readError.value = ''
    }
    catch (e) {
      if (!latest())
        return
      readError.value = (e as Error).message
    }

    if (latest())
      timer = setTimeout(poll, signIn.value?.state === 'pending' ? 1500 : 5000)
  }

  /** `awaitRead` keeps the controls disabled until the accounts are read again. */
  async function action<T>(operation: () => Promise<T>, awaitRead = true): Promise<T | undefined> {
    // Every control is disabled meanwhile, which takes the focus from the one just used.
    const held = document.activeElement
    busy.value = true
    actionError.value = ''
    try {
      const result = await operation()
      const read = poll()
      if (awaitRead)
        await read
      return result
    }
    catch (e) {
      actionError.value = (e as Error).message
      return undefined
    }
    finally {
      busy.value = false
      void nextTick(() => keepFocusOn(held, null))
    }
  }

  const refreshOnFocus = () => void poll()
  onMounted(() => {
    void poll()
    window.addEventListener('focus', refreshOnFocus)
  })
  onBeforeUnmount(() => {
    disposed = true
    clearTimeout(timer)
    window.removeEventListener('focus', refreshOnFocus)
  })
  return {
    accounts,
    signIn,
    required,
    loaded,
    busy,
    error,
    readError,
    clearError: () => {
      actionError.value = ''
    },
    refresh: () => action(async () => {
      const result = await refreshCodingAgentAccounts(api, {})
      if (result.kind === 'humanRequired')
        throw new Error(result.message)
      apply(result.overview)
    }),
    add: (provider: Provider, name: string, modelProvider: string | null = null) => action(async () => {
      const result = await connectCodingAgentAccount(api, {
        provider,
        name,
        modelProvider,
        apiKey: null,
      })
      if (result.kind === 'signIn') {
        analytics.track('coding_agent_account_added', { provider, auth_kind: 'oauth' })
        return result.signIn
      }

      throw new Error(result.kind === 'connected' ? 'Connect this account in Connections with an owner session.' : result.message)
    }),
    connectKey: (provider: Provider, name: string, modelProvider: string, apiKey: string, id?: string) => action(async () => {
      const result = id
        ? await replaceCodingAgentAccountKey(api, { accountId: id, modelProvider, apiKey })
        : await connectCodingAgentAccount(api, {
            provider,
            name,
            modelProvider,
            apiKey,
          })
      if (result.kind === 'connected') {
        if (!id)
          analytics.track('coding_agent_account_added', { provider, auth_kind: 'api_key' })
        return result.account
      }

      throw new Error(result.kind === 'signIn' ? 'Connect this account in Connections with an owner session.' : result.message)
    }),
    reconnect: (id: string) => action(async () => {
      const result = await reconnectCodingAgentAccount(api, { accountId: id })
      if (result.kind === 'signIn')
        return result.signIn
      throw new Error(result.kind === 'connected' ? 'Reconnect this account in Connections with an owner session.' : result.message)
    }),
    submitCode: (code: string) => action(async () => {
      requireCompleted(await submitCodingAgentAccountCode(api, { code }))
      return true
    }),
    cancel: () => action(async () => {
      requireCompleted(await cancelCodingAgentAccountSignIn(api, {}))
      // Known at once, even when the accounts cannot be read right after.
      signIn.value = null
      return true
    }, false),
    update: (id: string, patch: Partial<Pick<Account, 'name' | 'enabled' | 'maxConcurrentRuns'>>) => action(async () => {
      const account = accounts.value.find(account => account.id === id)
      if (!account)
        throw new Error('Reload the account and try again.')
      const updated = await replaceCodingAgentAccount(api, {
        accountId: id,
        revision: account.revision,
        settings: {
          name: account.name,
          enabled: account.enabled,
          maxConcurrentRuns: account.maxConcurrentRuns,
          ...patch,
        },
      })
      if (patch.enabled !== undefined)
        analytics.track('coding_agent_account_toggled', { provider: account.provider, paused: !patch.enabled })
      return updated
    }),
    reorder: (provider: Provider, ids: string[]) => action(async () => {
      const result = await orderCodingAgentAccounts(api, { provider, ids })
      if (result.kind === 'unsupported')
        throw new Error(result.message)
      apply(result.overview)
    }),
    remove: (id: string) => action(async () => {
      const provider = accounts.value.find(account => account.id === id)?.provider
      requireCompleted(await deleteCodingAgentAccount(api, { accountId: id }))
      analytics.track('coding_agent_account_deleted', provider ? { provider } : undefined)
      return true
    }),
  }
}

export type AccountsState = ReturnType<typeof useAccounts>
