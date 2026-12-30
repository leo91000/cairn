import type { PostHog } from 'posthog-js/no-external'
import type { Router } from 'vue-router'
import type { ConversationExecution } from '../../../packages/contracts/generated/typescript/ConversationExecution'
import { ref } from 'vue'
import {
  installationSubdomains,
  rememberPreference,
  sharedPreference,
} from './beacon-location'
import { performancePreference } from './client-performance-preference'

declare const __CAIRN_WEB_BUILD_ID__: string

export type AnalyticsProperties = Record<string, string | number | boolean | null | undefined>

export interface AnalyticsConfig {
  apiKey: string
  host?: string
}

export interface AnalyticsContext {
  installationRole?: 'owner' | 'member' | 'none'
  transportRoute?: 'direct' | 'relay' | 'offline' | 'none'
}

export type AnalyticsScreen
  = | 'fil'
    | 'chats'
    | 'chat'
    | 'agents'
    | 'agent_detail'
    | 'coding_agent_config'
    | 'projects'
    | 'skills'
    | 'connections'
    | 'nodes'
    | 'plugins'
    | 'plugin_detail'
    | 'plugin_oauth_callback'
    | 'mcps'
    | 'mcp_detail'
    | 'mcp_callback'
    | 'rules'
    | 'rule_editor'
    | 'settings'
    | 'settings_account'
    | 'settings_installation'
    | 'settings_sensitive'
    | 'claim'
    | 'authorize'
    | 'privacy'
    | 'sign_in'
    | 'other'

export type AnalyticsEventName
  = | 'sign_in_started'
    | 'installation_switched'
    | 'transport_route_changed'
    | 'theme_changed'
    | 'analytics_preference_changed'
    | 'performance_diagnostics_toggled'
    | 'command_palette_opened'
    | 'search_opened'
    | 'conversation_search_completed'
    | 'conversation_passage_opened'
    | 'conversation_group_changed'
    | 'conversation_queue_processed'
    | 'quick_entry_opened'
    | 'code_review_opened'
    | 'code_review_guided'
    | 'code_review_sent'
    | 'secret_detected'
    | 'secret_reviewed'
    | 'secret_reference_checked'
    | 'secret_reference_saved'
    | 'secret_request_decided'
    | 'conversation_created'
    | 'conversation_message_sent'
    | 'conversation_first_response_received'
    | 'conversation_run_finished'
    | 'dictation_started'
    | 'dictation_completed'
    | 'dictation_failed'
    | 'annotation_added'
    | 'visual_comparison_opened'
    | 'conversation_composer_expanded'
    | 'conversation_fallback_left'
    | 'conversation_panel_opened'
    | 'conversation_drawer_opened'
    | 'workspace_sidebar_toggled'
    | 'fil_project_filtered'
    | 'conversation_title_opened'
    | 'conversation_disk_wait_opened'
    | 'conversation_prompt_selected'
    | 'project_repository_opened'
    | 'conversation_forked'
    | 'conversation_deleted'
    | 'conversation_run_stopped'
    | 'conversation_run_retried'
    | 'conversation_queue_toggled'
    | 'conversation_question_answered'
    | 'conversation_follow_started'
    | 'conversation_side_question_asked'
    | 'conversation_snoozed'
    | 'conversation_unsnoozed'
    | 'conversation_node_changed'
    | 'conversation_share_link_created'
    | 'conversation_share_link_revoked'
    | 'conversation_wait_resumed'
    | 'conversation_followup_updated'
    | 'github_links_opened'
    | 'github_link_updated'
    | 'conversation_goal_set'
    | 'conversation_goal_updated'
    | 'artifact_opened'
    | 'artifact_visibility_changed'
    | 'model_picker_opened'
    | 'model_comparison_started'
    | 'model_comparison_chosen'
    | 'agent_created'
    | 'agent_updated'
    | 'agent_deleted'
    | 'agent_browser_profile_deleted'
    | 'agent_member_access_updated'
    | 'coding_agent_config_saved'
    | 'coding_agent_account_added'
    | 'coding_agent_account_toggled'
    | 'coding_agent_account_deleted'
    | 'project_created'
    | 'project_updated'
    | 'project_deleted'
    | 'skill_created'
    | 'skill_updated'
    | 'skill_imported'
    | 'skill_deleted'
    | 'plugin_instance_created'
    | 'plugin_instance_updated'
    | 'plugin_instance_deleted'
    | 'plugin_instance_tested'
    | 'mcp_server_created'
    | 'mcp_server_updated'
    | 'mcp_server_deleted'
    | 'rule_created'
    | 'rule_updated'
    | 'rule_toggled'
    | 'rule_tried'
    | 'rule_overlap_opened'
    | 'rule_deleted'
    | 'node_token_created'
    | 'node_updated'
    | 'node_deleted'
    | 'node_disks_cleaned'
    | 'installation_settings_saved'
    | 'notifications_toggled'

const preferenceKey = 'cairn_analytics'
const defaultProxyHost = '/api/account/analytics/posthog'
const maxPendingOperations = 64

function readStoredPreference(): boolean | undefined {
  let value: string | null | undefined
  try {
    value = sharedPreference(preferenceKey)
  }
  catch { /* Cookie access may be unavailable. */ }

  if (value !== 'true' && value !== 'false') {
    try {
      value = localStorage.getItem(preferenceKey)
    }
    catch { /* Keep in-memory choice if storage is unavailable. */ }
  }

  return value === 'true' ? true : value === 'false' ? false : undefined
}

export function writeStoredAnalyticsPreference(value: boolean) {
  const serialized = value ? 'true' : 'false'
  try {
    localStorage.setItem(preferenceKey, serialized)
  }
  catch { /* Cookie still updates independently. */ }

  try {
    const secure = typeof window !== 'undefined' && window.location?.protocol === 'https:' ? '; Secure' : ''
    if (installationSubdomains) {
      if (typeof document !== 'undefined')
        document.cookie = `${encodeURIComponent(preferenceKey)}=; Path=/; SameSite=Lax; Max-Age=0${secure}`
      rememberPreference(preferenceKey, serialized)
    }
    else if (typeof document !== 'undefined') {
      document.cookie = `${encodeURIComponent(preferenceKey)}=${serialized}; Path=/; SameSite=Lax; Max-Age=31536000${secure}`
    }
  }
  catch { /* Local storage already recorded the choice. */ }
}

// What follows them in an address names something of the person's: an identifier, or a skill and its place.
const namedAfter = new Set(['installations', 'chats', 'agents', 'plugins', 'mcps', 'rules', 'conversations', 'artifacts', 'skills', 'projects'])
const uuidPattern = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i

/** Strip slugs, UUIDs, queries and fragments from URLs before they reach PostHog. */
export function sanitizeAnalyticsUrl(input: string): string {
  try {
    const parsed = new URL(input, 'https://cairn.invalid')
    const segments = parsed.pathname.split('/').filter(Boolean)
    const normalized: string[] = []
    // An installation may itself be called “skills” or “installations”: its own name announces nothing.
    const installation = segments.indexOf('installations')
    const announces = (index: number) => installation >= 0 && index === installation + 1 ? undefined : segments[index]
    for (let index = 0; index < segments.length; index++) {
      const segment = segments[index]!
      const previous = announces(index - 1)
      if (uuidPattern.test(segment)) {
        normalized.push(':id')
      }
      else if (announces(index - 2) === 'skills') {
        normalized.push(':name')
      }
      else if (previous && namedAfter.has(previous) && (previous === 'skills' || !['new', 'callback', 'oauth'].includes(segment))) {
        normalized.push(previous === 'skills' ? ':scope' : ':id')
      }
      else {
        normalized.push(segment)
      }
    }

    return `/${normalized.join('/')}`
  }
  catch {
    return '/'
  }
}

export function normalizeAnalyticsScreen(
  records: readonly { path: string }[],
  params?: Record<string, unknown>,
): AnalyticsScreen {
  const template = records.at(-1)?.path || ''
  if (template === '/' || template === '/fil')
    return 'fil'
  if (template.startsWith('/chats'))
    return params?.id ? 'chat' : 'chats'
  if (template === '/agents')
    return 'agents'
  if (template === '/agents/:id')
    return 'agent_detail'
  if (template.includes('/configuration/') || template.startsWith('/settings/coding-agents/'))
    return 'coding_agent_config'
  if (template === '/projects' || template.startsWith('/projects/'))
    return 'projects'
  if (template === '/skills' || template.startsWith('/skills/'))
    return 'skills'
  if (template === '/connections')
    return 'connections'
  if (template === '/nodes')
    return 'nodes'
  if (template === '/plugins')
    return 'plugins'
  if (template === '/plugins/oauth/callback')
    return 'plugin_oauth_callback'
  if (template.startsWith('/plugins/'))
    return 'plugin_detail'
  if (template === '/mcps')
    return 'mcps'
  if (template === '/mcps/callback')
    return 'mcp_callback'
  if (template.startsWith('/mcps/'))
    return 'mcp_detail'
  if (template === '/rules')
    return 'rules'
  if (template.startsWith('/rules/'))
    return 'rule_editor'
  if (template.startsWith('/settings')) {
    const section = typeof params?.section === 'string' ? params.section : ''
    if (section === 'account')
      return 'settings_account'
    if (section === 'installation')
      return 'settings_installation'
    if (section === 'sensitive')
      return 'settings_sensitive'
    return 'settings'
  }

  if (template === '/claim')
    return 'claim'
  if (template === '/authorize')
    return 'authorize'
  if (template === '/privacy')
    return 'privacy'
  return 'other'
}

const urlPropertyKeys = new Set([
  '$current_url',
  '$pathname',
  '$initial_current_url',
  '$initial_pathname',
  '$session_entry_url',
  '$session_entry_pathname',
  '$prev_pageview_pathname',
])

const droppedBasePropertyKeys = new Set([
  'referrer',
  'referring_domain',
  'host',
  'title',
  'search_engine',
  'ph_keyword',
  'gad_source',
  'mc_cid',
  'gclsrc',
  'gbraid',
  'wbraid',
  'msclkid',
  'li_fat_id',
  'igshid',
  'rdt_cid',
  'epik',
  'sccid',
  'sscid',
  'oppref',
  'bfcid',
  '_kx',
  '_gl',
])

function shouldDropPostHogProperty(key: string): boolean {
  if (key.startsWith('$$'))
    return true
  const normalized = key
    .replace(/^\$session_entry_/, '')
    .replace(/^\$initial_/, '')
    .replace(/^\$/, '')
    .toLowerCase()
  return droppedBasePropertyKeys.has(normalized)
    || normalized.startsWith('utm_')
    || normalized.endsWith('clid')
}

export function sanitizePostHogProperties(properties: Record<string, any>) {
  const sanitized: Record<string, any> = { ...properties }
  for (const key of Object.keys(sanitized)) {
    if (shouldDropPostHogProperty(key)) {
      delete sanitized[key]
      continue
    }

    if (urlPropertyKeys.has(key) && typeof sanitized[key] === 'string' && sanitized[key] && sanitized[key] !== '$direct')
      sanitized[key] = sanitizeAnalyticsUrl(sanitized[key])
  }

  if (sanitized.$set && typeof sanitized.$set === 'object' && !Array.isArray(sanitized.$set))
    sanitized.$set = sanitizePostHogProperties(sanitized.$set)
  if (sanitized.$set_once && typeof sanitized.$set_once === 'object' && !Array.isArray(sanitized.$set_once))
    sanitized.$set_once = sanitizePostHogProperties(sanitized.$set_once)

  return sanitized
}

export function sanitizePostHogEvent<T extends {
  event?: string
  properties?: Record<string, any>
  $set?: Record<string, any>
  $set_once?: Record<string, any>
}>(
  event: T | null,
): T | null {
  if (!event || event.event?.startsWith('$$'))
    return null
  const sanitized = { ...event }
  if (sanitized.properties && typeof sanitized.properties === 'object')
    sanitized.properties = sanitizePostHogProperties(sanitized.properties)
  if (sanitized.$set && typeof sanitized.$set === 'object' && !Array.isArray(sanitized.$set))
    sanitized.$set = sanitizePostHogProperties(sanitized.$set)
  if (sanitized.$set_once && typeof sanitized.$set_once === 'object' && !Array.isArray(sanitized.$set_once))
    sanitized.$set_once = sanitizePostHogProperties(sanitized.$set_once)
  return sanitized
}

function cleanProperties(properties?: AnalyticsProperties): Record<string, string | number | boolean> {
  const result: Record<string, string | number | boolean> = {}
  if (!properties)
    return result
  for (const [key, value] of Object.entries(properties)) {
    if (typeof value === 'string' || typeof value === 'number' || typeof value === 'boolean')
      result[key] = value
  }

  return result
}

function readDomPostHogConfig(): AnalyticsConfig | null {
  if (typeof document === 'undefined')
    return null
  const apiKey = document.getElementById('app')?.getAttribute('data-posthog-key')?.trim()
  if (!apiKey)
    return null
  return { apiKey, host: defaultProxyHost }
}

function isSdkIdentified(sdk: PostHog): boolean {
  const internal = sdk as PostHog & {
    _isIdentified?: () => boolean
    get_property?: (key: string) => unknown
  }
  if (typeof internal._isIdentified === 'function')
    return Boolean(internal._isIdentified())
  return internal.get_property?.('$user_state') === 'identified'
}

type PendingOperation = (client: PostHog) => void

export interface AnalyticsRuntimeOptions {
  loadSdk?: () => Promise<PostHog>
  readPreference?: () => boolean | undefined
  writePreference?: (value: boolean) => void
  initialConfig?: AnalyticsConfig | null
  buildId?: string
}

// Live frames come from the installation. Never pass arbitrary strings from
// an unvalidated frame to the analytics SDK, even for numeric properties.
function validatedTiming(timing: ConversationExecution['turnTiming']) {
  if (!timing)
    return
  const {
    queueMs,
    executionMs,
    totalMs,
    firstActivityMs,
    firstTextMs,
  } = timing
  if (![queueMs, executionMs, totalMs].every(ms => Number.isSafeInteger(ms) && ms >= 0))
    return
  if (queueMs + executionMs !== totalMs)
    return
  if ([firstActivityMs, firstTextMs].some(ms => ms != null && (!Number.isSafeInteger(ms) || ms < 0 || ms > executionMs)))
    return
  return timing
}

export function createAnalyticsRuntime(options: AnalyticsRuntimeOptions = {}) {
  const preference = performancePreference({
    read: options.readPreference ?? readStoredPreference,
    write: options.writePreference ?? writeStoredAnalyticsPreference,
  })
  const enabled = ref(preference.refresh())
  const configured = ref(false)
  const buildId = options.buildId ?? (typeof __CAIRN_WEB_BUILD_ID__ === 'string' ? __CAIRN_WEB_BUILD_ID__ : 'development')

  let config: AnalyticsConfig | null = options.initialConfig !== undefined ? options.initialConfig : readDomPostHogConfig()
  configured.value = Boolean(config?.apiKey)

  let client: PostHog | null = null
  let loading: Promise<void> | null = null
  let initializedKey = ''
  let identifiedAccountId = ''
  let pendingIdentity: { accountId: string, email: string } | null = null
  let pendingReset = false
  let pendingResetIfIdentified = false
  // Only correlate turns submitted on this client. Never persist or send these IDs.
  const turns = new Map<string, { chatId: string, finished: boolean }>()
  let lastScreen: AnalyticsScreen | '' = ''
  let currentContext: AnalyticsContext = { installationRole: 'none', transportRoute: 'none' }
  const pending: PendingOperation[] = []

  function baseProperties() {
    return {
      platform: 'web',
      build_id: buildId,
      installation_role: currentContext.installationRole ?? 'none',
      transport_route: currentContext.transportRoute ?? 'none',
    }
  }

  function enqueue(operation: PendingOperation) {
    if (!config?.apiKey)
      return
    if (client) {
      operation(client)
      return
    }

    if (pending.length >= maxPendingOperations)
      pending.shift()
    pending.push(operation)
    void ensureLoaded()
  }

  function resetSdk(sdk: PostHog) {
    sdk.reset()
    if (!enabled.value)
      sdk.opt_out_capturing()
    else if (sdk.has_opted_out_capturing?.())
      sdk.opt_in_capturing({ captureEventName: false })
  }

  function flushIdentity() {
    if (!pendingIdentity || !enabled.value || !config?.apiKey)
      return
    if (identifiedAccountId === pendingIdentity.accountId)
      return
    const target = pendingIdentity
    identifiedAccountId = target.accountId
    enqueue((sdk) => {
      if (isSdkIdentified(sdk) && sdk.get_distinct_id?.() !== target.accountId)
        resetSdk(sdk)
      sdk.identify(target.accountId, target.email ? { email: target.email } : undefined)
    })
  }

  async function ensureLoaded() {
    if (!config?.apiKey || !enabled.value)
      return
    if (client && initializedKey === config.apiKey)
      return
    if (loading)
      return loading

    const target = config
    loading = (async () => {
      try {
        const sdk = options.loadSdk
          ? await options.loadSdk()
          : (await import('posthog-js/no-external')).default
        if (!config || config.apiKey !== target.apiKey)
          return
        sdk.init(target.apiKey, {
          api_host: target.host || defaultProxyHost,
          autocapture: false,
          capture_pageview: false,
          capture_pageleave: true,
          disable_session_recording: true,
          disable_surveys: true,
          disable_conversations: true,
          disable_product_tours: true,
          disable_external_dependency_loading: true,
          advanced_disable_flags: true,
          advanced_disable_feature_flags: true,
          advanced_disable_feature_flags_on_first_load: true,
          save_campaign_params: false,
          save_referrer: false,
          persistence: 'localStorage',
          person_profiles: 'identified_only',
          before_send: sanitizePostHogEvent,
          opt_out_capturing_by_default: !enabled.value,
        })
        initializedKey = target.apiKey
        client = sdk
        if (pendingReset) {
          pendingReset = false
          pendingResetIfIdentified = false
          resetSdk(sdk)
        }
        else if (pendingResetIfIdentified) {
          pendingResetIfIdentified = false
          if (isSdkIdentified(sdk))
            resetSdk(sdk)
        }

        if (enabled.value) {
          if (sdk.has_opted_out_capturing?.())
            sdk.opt_in_capturing({ captureEventName: false })

          const operations = pending.splice(0, pending.length)
          for (const operation of operations)
            operation(sdk)
        }
        else {
          sdk.opt_out_capturing()
          pending.length = 0
        }
      }
      catch {
        // Analytics must never interrupt product behavior.
      }
      finally {
        loading = null
      }
    })()

    return loading
  }

  function configure(next: AnalyticsConfig | null | undefined) {
    const apiKey = next?.apiKey?.trim() || ''
    if (!apiKey)
      return
    if (config?.apiKey === apiKey && (config.host || defaultProxyHost) === (next?.host || defaultProxyHost)) {
      flushIdentity()
      if (enabled.value && (pending.length > 0 || pendingReset || pendingResetIfIdentified))
        void ensureLoaded()
      return
    }

    config = { apiKey, host: next?.host || defaultProxyHost }
    configured.value = true
    if (enabled.value) {
      flushIdentity()
      if (pending.length > 0 || pendingReset || pendingResetIfIdentified)
        void ensureLoaded()
    }
  }

  function setEnabled(next: boolean) {
    const previous = enabled.value
    if (previous === next)
      return
    if (!next) {
      if (config?.apiKey && client) {
        client.capture(
          'analytics_preference_changed',
          { ...baseProperties(), enabled: false },
          { send_instantly: true },
        )
        client.opt_out_capturing()
      }

      turns.clear()
      pending.length = 0
      identifiedAccountId = ''
      enabled.value = preference.set(false)
      return
    }

    enabled.value = preference.set(true)
    if (config?.apiKey) {
      enqueue((sdk) => {
        sdk.opt_in_capturing({ captureEventName: false })
      })
      flushIdentity()
      enqueue((sdk) => {
        sdk.capture('analytics_preference_changed', { ...baseProperties(), enabled: true })
      })
    }
  }

  function identify(accountId: string, email: string) {
    if (!accountId)
      return
    if (pendingIdentity?.accountId !== accountId)
      turns.clear()
    pendingResetIfIdentified = false
    pendingIdentity = { accountId, email }
    flushIdentity()
  }

  function reset() {
    turns.clear()
    pendingIdentity = null
    identifiedAccountId = ''
    lastScreen = ''
    pending.length = 0
    if (client) {
      pendingReset = false
      pendingResetIfIdentified = false
      resetSdk(client)
      return
    }

    pendingReset = true
    pendingResetIfIdentified = false
    if (enabled.value && config?.apiKey)
      void ensureLoaded()
  }

  function resetIfIdentified() {
    turns.clear()
    pendingIdentity = null
    identifiedAccountId = ''
    lastScreen = ''
    if (client) {
      if (isSdkIdentified(client))
        resetSdk(client)
      return
    }

    pendingResetIfIdentified = true
    if (enabled.value && config?.apiKey)
      void ensureLoaded()
  }

  function setContext(next: AnalyticsContext) {
    currentContext = {
      ...currentContext,
      ...next,
    }
  }

  function track(event: AnalyticsEventName, properties?: AnalyticsProperties) {
    if (!enabled.value || !config?.apiKey)
      return
    const payload = {
      ...baseProperties(),
      ...cleanProperties(properties),
    }
    enqueue((sdk) => {
      sdk.capture(event, payload)
    })
  }

  function turnSent(chatId: string, messageId: string) {
    if (!enabled.value || !config?.apiKey || !messageId || turns.has(messageId))
      return
    if (turns.size >= 128)
      turns.delete(turns.keys().next().value!)
    turns.set(messageId, { chatId, finished: false })
  }

  /** A turn `moving` to another coding agent stops on the way: that is not its end. */
  function observeTurn(run: ConversationExecution, moving = false) {
    const messageId = run.chatExecution?.messageId
    if (moving || !messageId || !['succeeded', 'failed', 'cancelled', 'interrupted'].includes(run.status))
      return
    const turn = turns.get(messageId)
    if (!turn || turn.finished || turn.chatId !== run.chatId)
      return
    turn.finished = true

    const provider = run.provider ?? run.snapshot?.agent?.provider
    const codingAgent = provider && ['claude', 'codex', 'opencode', 'antigravity', 'acp'].includes(provider) ? provider : 'unknown'
    const timing = validatedTiming(run.turnTiming)
    if (timing?.firstTextMs != null) {
      track('conversation_first_response_received', {
        coding_agent: codingAgent,
        timing_source: 'server',
        latency_ms: timing.queueMs + timing.firstTextMs,
      })
    }

    track('conversation_run_finished', {
      coding_agent: codingAgent,
      status: run.status,
      timing_source: timing ? 'server' : 'unavailable',
      responded: timing ? timing.firstTextMs != null : undefined,
      queue_ms: timing?.queueMs,
      first_activity_ms: timing?.firstActivityMs,
      first_text_ms: timing?.firstTextMs,
      execution_ms: timing?.executionMs,
      total_ms: timing?.totalMs,
    })
  }

  function trackScreen(screen: AnalyticsScreen, properties?: AnalyticsProperties) {
    if (!enabled.value || !config?.apiKey)
      return
    if (screen === lastScreen)
      return
    lastScreen = screen
    const payload = {
      ...baseProperties(),
      ...cleanProperties(properties),
      screen,
      $current_url: `/${screen}`,
    }
    enqueue((sdk) => {
      sdk.capture('$pageview', payload)
    })
  }

  function trackRoute(route: { matched?: readonly { path: string }[], params?: Record<string, unknown> } | null | undefined) {
    if (!route?.matched?.length)
      return
    trackScreen(normalizeAnalyticsScreen(route.matched, route.params))
  }

  function attachRouter(router: Router) {
    return router.afterEach((to, _from, failure) => {
      if (failure)
        return
      trackRoute(to)
    })
  }

  return {
    enabled,
    configured,
    configure,
    setEnabled,
    identify,
    reset,
    resetIfIdentified,
    setContext,
    track,
    turnSent,
    observeTurn,
    trackScreen,
    trackRoute,
    attachRouter,
  }
}

export const analytics = createAnalyticsRuntime()
