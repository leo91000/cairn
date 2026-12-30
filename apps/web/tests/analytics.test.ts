import type { ConversationExecution } from '../../../packages/contracts/generated/typescript/ConversationExecution'
import type { AnalyticsConfig } from '../src/analytics'
import {
  describe,
  expect,
  it,
  vi,
} from 'vitest'
import {
  createAnalyticsRuntime,
  normalizeAnalyticsScreen,
  sanitizeAnalyticsUrl,
  sanitizePostHogEvent,
  sanitizePostHogProperties,
  writeStoredAnalyticsPreference,
} from '../src/analytics'

function fakePostHog(options?: { distinctId?: string, identified?: boolean }) {
  let defaultOptOut = false
  let optedOut = false
  let distinctId = options?.distinctId ?? 'anon-initial'
  let identified = options?.identified ?? false
  return {
    init: vi.fn((_key: string, config?: { opt_out_capturing_by_default?: boolean }) => {
      defaultOptOut = Boolean(config?.opt_out_capturing_by_default)
      optedOut = defaultOptOut
    }),
    capture: vi.fn(),
    identify: vi.fn((nextId: string) => {
      distinctId = nextId
      identified = true
    }),
    reset: vi.fn(() => {
      distinctId = `anon-reset-${Math.random()}`
      identified = false
      // Mirror posthog-js@1.467.1 consent.reset(), which restores opt_out_capturing_by_default.
      optedOut = defaultOptOut
    }),
    get_distinct_id: vi.fn(() => distinctId),
    _isIdentified: vi.fn(() => identified),
    has_opted_out_capturing: vi.fn(() => optedOut),
    opt_in_capturing: vi.fn(() => { optedOut = false }),
    opt_out_capturing: vi.fn(() => { optedOut = true }),
  }
}

function enabledRuntime(sdk: ReturnType<typeof fakePostHog>, initialConfig: AnalyticsConfig | null, buildId?: string) {
  return createAnalyticsRuntime({
    loadSdk: vi.fn(async () => sdk as any),
    initialConfig,
    readPreference: () => true,
    writePreference: vi.fn(),
    buildId,
  })
}

describe('analytics', () => {
  it('sanitizes URLs to strip conversation UUIDs, installation slugs, queries and hashes', () => {
    expect(sanitizeAnalyticsUrl('https://my-team.cairn.build/chats/550e8400-e29b-41d4-a716-446655440000?secret=1#frag'))
      .toBe('/chats/:id')
    expect(sanitizeAnalyticsUrl('https://cairn.build/installations/acme/agents/abc123/configuration/codex?x=1'))
      .toBe('/installations/:id/agents/:id/configuration/codex')
    expect(sanitizeAnalyticsUrl('/rules/new')).toBe('/rules/new')
    expect(sanitizeAnalyticsUrl('/rules/rule-42/edit')).toBe('/rules/:id/edit')
    expect(sanitizeAnalyticsUrl('/plugins/oauth/callback?code=secret')).toBe('/plugins/oauth/callback')
    expect(sanitizeAnalyticsUrl('https://cairn.build/conversations/deadbeef1234567890')).toBe('/conversations/:id')
    expect(sanitizeAnalyticsUrl('https://cairn.build/artifacts/deadbeef1234567890')).toBe('/artifacts/:id')
    expect(sanitizeAnalyticsUrl('https://cairn.build/skills/global/acme-secret-plan')).toBe('/skills/:scope/:name')
    expect(sanitizeAnalyticsUrl('/installations/acme/skills/550e8400-e29b-41d4-a716-446655440000/new')).toBe('/installations/:id/skills/:id/:name')
    expect(sanitizeAnalyticsUrl('/skills')).toBe('/skills')
    expect(sanitizeAnalyticsUrl('/projects/secret-project')).toBe('/projects/:id')
    expect(sanitizeAnalyticsUrl('/projects')).toBe('/projects')
    // An installation can be called like a page.
    expect(sanitizeAnalyticsUrl('/installations/skills/settings/agents')).toBe('/installations/:id/settings/agents')
    expect(sanitizeAnalyticsUrl('/installations/skills/skills/global/acme-secret-plan')).toBe('/installations/:id/skills/:scope/:name')
    expect(sanitizeAnalyticsUrl('/installations/agents/settings')).toBe('/installations/:id/settings')
    expect(sanitizeAnalyticsUrl('/installations/installations/skills/global/acme-secret-plan')).toBe('/installations/:id/skills/:scope/:name')
    expect(sanitizeAnalyticsUrl('/installations/installations/chats/acme-secret-plan')).toBe('/installations/:id/chats/:id')
  })

  it('normalizes router templates to closed screen names', () => {
    expect(normalizeAnalyticsScreen([{ path: '/' }])).toBe('fil')
    expect(normalizeAnalyticsScreen([{ path: '/chats/:id?' }], { id: 'chat-1' })).toBe('chat')
    expect(normalizeAnalyticsScreen([{ path: '/chats/:id?' }], {})).toBe('chats')
    expect(normalizeAnalyticsScreen([{ path: '/settings/:section(account|installation|sensitive)?' }], { section: 'account' })).toBe('settings_account')
    expect(normalizeAnalyticsScreen([{ path: '/agents/:id' }], { id: 'a1' })).toBe('agent_detail')
    expect(normalizeAnalyticsScreen([{ path: '/projects/:id' }], { id: 'p1' })).toBe('projects')
    expect(normalizeAnalyticsScreen([{ path: '/rules/:id/edit' }], { id: 'r1' })).toBe('rule_editor')
    expect(normalizeAnalyticsScreen([{ path: '/skills/:scope?/:name?' }], { scope: 'global', name: 'secret-plan' })).toBe('skills')
  })

  it('sanitizes PostHog built-in URL, session entry, referrer, search, campaign, and host properties', () => {
    const cleaned = sanitizePostHogProperties({
      $current_url: 'https://secret.cairn.build/chats/550e8400-e29b-41d4-a716-446655440000?token=xyz',
      $pathname: '/chats/550e8400-e29b-41d4-a716-446655440000',
      $referrer: 'https://github.com/acme-corp/private-repo/pull/99',
      $session_entry_url: 'https://acme-secret.cairn.build/chats/550e8400-e29b-41d4-a716-446655440000?token=secret#frag',
      $session_entry_referrer: 'https://github.com/acme-corp/private-repo/pull/99',
      $session_entry_pathname: '/chats/550e8400-e29b-41d4-a716-446655440000',
      $session_entry_referring_domain: 'github.com',
      $session_entry_host: 'acme-secret.cairn.build',
      $session_entry_search_engine: 'google',
      $session_entry_ph_keyword: 'secret internal search',
      $session_entry_utm_source: 'secret-campaign',
      $session_entry_gclid: 'secret-click-id',
      $prev_pageview_pathname: '/agents/secret-agent-id',
      $initial_host: 'acme-secret.cairn.build',
      $initial_pathname: '/chats/550e8400-e29b-41d4-a716-446655440000',
      $initial_referrer: 'https://github.com/acme-corp/private-repo/pull/99',
      $search_engine: 'google',
      ph_keyword: 'secret internal search',
      utm_source: 'secret-campaign',
      utm_custom_tag: 'secret-custom-utm',
      gclid: 'secret-click-id',
      fbclid: 'secret-fb',
      gad_source: '1',
      _kx: 'secret-kx',
      $host: 'secret.cairn.build',
      $referring_domain: 'secret.cairn.build',
      $title: 'Secret title',
      title: 'Secret Conversation Title',
      $set_once: {
        $initial_current_url: 'https://acme-secret.cairn.build/chats/550e8400-e29b-41d4-a716-446655440000',
        $initial_host: 'acme-secret.cairn.build',
        $initial_pathname: '/chats/550e8400-e29b-41d4-a716-446655440000',
        $initial_referring_domain: 'acme-secret.cairn.build',
        $referrer: 'https://github.com/acme-corp/private-repo/pull/99',
        $search_engine: 'google',
        ph_keyword: 'secret internal search',
        utm_source: 'secret-campaign',
        gclid: 'secret-click-id',
      },
      coding_agent: 'claude',
    })
    expect(cleaned).toEqual({
      $current_url: '/chats/:id',
      $pathname: '/chats/:id',
      $session_entry_url: '/chats/:id',
      $session_entry_pathname: '/chats/:id',
      $prev_pageview_pathname: '/agents/:id',
      $initial_pathname: '/chats/:id',
      $set_once: {
        $initial_current_url: '/chats/:id',
        $initial_pathname: '/chats/:id',
      },
      coding_agent: 'claude',
    })

    const event = sanitizePostHogEvent({
      event: '$pageview',
      properties: {
        $session_entry_url: 'https://acme.cairn.build/chats/550e8400-e29b-41d4-a716-446655440000?secret=1',
        $host: 'acme.cairn.build',
      },
      $set: {
        $current_url: 'https://acme.cairn.build/rules/rule-9/edit',
        email: 'dev@example.test',
      },
    })
    expect(event).toEqual({
      event: '$pageview',
      properties: {
        $session_entry_url: '/chats/:id',
      },
      $set: {
        $current_url: '/rules/:id/edit',
        email: 'dev@example.test',
      },
    })

    expect(sanitizePostHogEvent({
      event: '$$client_ingestion_warning',
      properties: {
        $$client_ingestion_warning_message: 'posthog-js client rate limited on https://acme-secret.cairn.build/chats/550e8400-e29b-41d4-a716-446655440000',
      },
    })).toBeNull()
    expect(sanitizePostHogProperties({
      $$client_ingestion_warning_message: 'https://acme-secret.cairn.build/chats/550e8400-e29b-41d4-a716-446655440000',
      coding_agent: 'claude',
    })).toEqual({ coding_agent: 'claude' })
  })

  it('writes a host-only cairn_analytics cookie on single-origin deployments', () => {
    const cookies: string[] = []
    const originalDocument = globalThis.document
    const originalWindow = globalThis.window
    vi.stubGlobal('document', {
      get cookie() { return cookies.join('; ') },
      set cookie(value: string) { cookies.push(value) },
    })
    vi.stubGlobal('window', { location: { protocol: 'https:' } })
    try {
      writeStoredAnalyticsPreference(false)
      expect(cookies.some(entry => entry.startsWith('cairn_analytics=false; Path=/; SameSite=Lax; Max-Age=31536000; Secure'))).toBe(true)
    }
    finally {
      vi.stubGlobal('document', originalDocument)
      vi.stubGlobal('window', originalWindow)
    }
  })

  it('stays completely inert when no PostHog key is configured', async () => {
    const loadSdk = vi.fn()
    const runtime = createAnalyticsRuntime({
      loadSdk,
      initialConfig: null,
      readPreference: () => true,
      writePreference: vi.fn(),
    })

    runtime.identify('acc-1', 'user@example.test')
    runtime.track('conversation_created', { coding_agent: 'claude' })
    runtime.trackScreen('fil')
    await Promise.resolve()

    expect(runtime.configured.value).toBe(false)
    expect(loadSdk).not.toHaveBeenCalled()
  })

  it('queues startup events, initializes with first-party proxy, identifies and respects opt-out', async () => {
    const sdk = fakePostHog()
    const loadSdk = vi.fn(async () => sdk as any)
    let stored: boolean | undefined = true
    const runtime = createAnalyticsRuntime({
      loadSdk,
      initialConfig: { apiKey: 'phc_test_123' },
      readPreference: () => stored,
      writePreference: (value) => { stored = value },
      buildId: 'test-build',
    })

    runtime.setContext({ installationRole: 'owner', transportRoute: 'direct' })
    runtime.identify('acc-1', 'dev@example.test')
    runtime.track('conversation_created', { coding_agent: 'codex', plan_mode: true })
    runtime.trackScreen('chat')

    await vi.waitFor(() => {
      expect(sdk.init).toHaveBeenCalledTimes(1)
    })

    expect(sdk.init).toHaveBeenCalledWith('phc_test_123', expect.objectContaining({
      api_host: '/api/account/analytics/posthog',
      autocapture: false,
      capture_pageview: false,
      disable_session_recording: true,
      disable_surveys: true,
      disable_external_dependency_loading: true,
      advanced_disable_flags: true,
      save_campaign_params: false,
      save_referrer: false,
      persistence: 'localStorage',
      before_send: sanitizePostHogEvent,
    }))
    // Normal opted-in startup must not emit an unsolicited $opt_in event.
    expect(sdk.opt_in_capturing).not.toHaveBeenCalled()
    expect(sdk.identify).toHaveBeenCalledWith('acc-1', { email: 'dev@example.test' })
    expect(sdk.capture).toHaveBeenCalledWith('conversation_created', expect.objectContaining({
      platform: 'web',
      build_id: 'test-build',
      installation_role: 'owner',
      transport_route: 'direct',
      coding_agent: 'codex',
      plan_mode: true,
    }))
    expect(sdk.capture).toHaveBeenCalledWith('$pageview', expect.objectContaining({
      screen: 'chat',
      $current_url: '/chat',
    }))

    // Opt-out sends instantly BEFORE persisting opt-out, calls opt_out_capturing, and suppresses further events.
    const order: string[] = []
    sdk.capture.mockImplementationOnce(() => {
      order.push('capture')
    })
    sdk.opt_out_capturing.mockImplementationOnce(() => {
      order.push('opt_out')
    })
    const runtimeWithOrder = createAnalyticsRuntime({
      loadSdk: vi.fn(async () => sdk as any),
      initialConfig: { apiKey: 'phc_test_123' },
      readPreference: () => true,
      writePreference: (value) => {
        order.push(`write:${value}`)
        stored = value
      },
      buildId: 'test-build',
    })
    runtimeWithOrder.identify('acc-1', 'dev@example.test')
    await vi.waitFor(() => {
      expect(sdk.init).toHaveBeenCalledTimes(2)
    })
    sdk.capture.mockClear()
    sdk.opt_out_capturing.mockClear()
    order.length = 0
    runtimeWithOrder.setEnabled(false)
    expect(stored).toBe(false)
    expect(sdk.capture).toHaveBeenCalledWith(
      'analytics_preference_changed',
      expect.objectContaining({ enabled: false }),
      { send_instantly: true },
    )
    expect(order).toEqual(['capture', 'opt_out', 'write:false'])

    sdk.capture.mockClear()
    runtimeWithOrder.track('model_comparison_started', { max_concurrent_tasks: 1, test_count: 2 })
    runtimeWithOrder.track('model_comparison_chosen')
    runtimeWithOrder.track('agent_created', { coding_agent: 'claude' })
    expect(sdk.capture).not.toHaveBeenCalled()

    // Reset clears identified user on sign-out while preserving opt-out state.
    runtimeWithOrder.reset()
    expect(sdk.reset).toHaveBeenCalledTimes(1)
    expect(sdk.has_opted_out_capturing()).toBe(true)
  })

  it('preserves pending identity across identify-before-configure and opt-out to opt-in transitions', async () => {
    const sdk = fakePostHog()
    const loadSdk = vi.fn(async () => sdk as any)
    let stored = false
    const runtime = createAnalyticsRuntime({
      loadSdk,
      initialConfig: null,
      readPreference: () => stored,
      writePreference: (value) => { stored = value },
      buildId: 'test-build',
    })

    // Identify arrives before configure and while opted out.
    runtime.identify('acc-42', 'reoptin@example.test')
    runtime.configure({ apiKey: 'phc_test_reoptin' })
    await Promise.resolve()
    expect(loadSdk).not.toHaveBeenCalled()

    // Opting back in silently opts PostHog in, identifies the signed-in user, and records the toggle.
    runtime.setEnabled(true)
    await vi.waitFor(() => {
      expect(sdk.identify).toHaveBeenCalledWith('acc-42', { email: 'reoptin@example.test' })
    })
    expect(sdk.opt_in_capturing).toHaveBeenCalledWith({ captureEventName: false })
    expect(sdk.capture).toHaveBeenCalledWith('analytics_preference_changed', expect.objectContaining({ enabled: true }))
  })

  it('tracks initial route views and deduplicates repeated screen transitions', async () => {
    const sdk = fakePostHog()
    const runtime = enabledRuntime(sdk, { apiKey: 'phc_test_route' }, 'test-build')
    const listeners: Array<(to: any, from: any, failure?: unknown) => void> = []
    runtime.attachRouter({
      afterEach(fn: (to: any, from: any, failure?: unknown) => void) {
        listeners.push(fn)
        return () => {}
      },
    } as any)

    runtime.trackRoute({ matched: [{ path: '/chats/:id?' }], params: { id: 'c1' } })
    listeners[0]!({ matched: [{ path: '/chats/:id?' }], params: { id: 'c1' } }, {})
    listeners[0]!({ matched: [{ path: '/agents' }], params: {} }, {})

    await vi.waitFor(() => {
      expect(sdk.capture).toHaveBeenCalledTimes(2)
    })
    expect(sdk.capture).toHaveBeenNthCalledWith(1, '$pageview', expect.objectContaining({ screen: 'chat' }))
    expect(sdk.capture).toHaveBeenNthCalledWith(2, '$pageview', expect.objectContaining({ screen: 'agents' }))
  })

  it('resets stale persisted PostHog identity on account switch or unauthenticated load without churning anonymous visitors', async () => {
    const staleSwitchSdk = fakePostHog({ distinctId: 'acc-1', identified: true })
    const switchOrder: string[] = []
    staleSwitchSdk.reset.mockImplementation(() => {
      switchOrder.push('reset')
    })
    staleSwitchSdk.identify.mockImplementation((id: string) => {
      switchOrder.push(`identify:${id}`)
    })
    const switchRuntime = enabledRuntime(staleSwitchSdk, { apiKey: 'phc_test_switch' })
    switchRuntime.identify('acc-2', 'two@example.test')
    await vi.waitFor(() => {
      expect(staleSwitchSdk.identify).toHaveBeenCalledWith('acc-2', { email: 'two@example.test' })
    })
    expect(switchOrder).toEqual(['reset', 'identify:acc-2'])

    // Reloading as the same already-identified account must NOT call reset.
    const sameAccountSdk = fakePostHog({ distinctId: 'acc-1', identified: true })
    const sameRuntime = enabledRuntime(sameAccountSdk, { apiKey: 'phc_test_same' })
    sameRuntime.identify('acc-1', 'one@example.test')
    await vi.waitFor(() => {
      expect(sameAccountSdk.identify).toHaveBeenCalledWith('acc-1', { email: 'one@example.test' })
    })
    expect(sameAccountSdk.reset).not.toHaveBeenCalled()

    // Unauthenticated load with stale identified localStorage resets BEFORE sign_in pageview.
    const staleUnauthSdk = fakePostHog({ distinctId: 'acc-1', identified: true })
    const unauthOrder: string[] = []
    staleUnauthSdk.reset.mockImplementation(() => {
      unauthOrder.push('reset')
    })
    staleUnauthSdk.capture.mockImplementation((event: string) => {
      unauthOrder.push(`capture:${event}`)
    })
    const unauthRuntime = enabledRuntime(staleUnauthSdk, null)
    unauthRuntime.resetIfIdentified()
    unauthRuntime.configure({ apiKey: 'phc_test_unauth' })
    unauthRuntime.trackScreen('sign_in')
    await vi.waitFor(() => {
      expect(staleUnauthSdk.capture).toHaveBeenCalledWith('$pageview', expect.objectContaining({ screen: 'sign_in' }))
    })
    expect(unauthOrder).toEqual(['reset', 'capture:$pageview'])

    // Fresh anonymous visitor keeps their anonymous distinct_id across sign_in.
    const anonSdk = fakePostHog({ distinctId: 'anon-1', identified: false })
    const anonRuntime = enabledRuntime(anonSdk, { apiKey: 'phc_test_anon' })
    anonRuntime.resetIfIdentified()
    anonRuntime.trackScreen('sign_in')
    await vi.waitFor(() => {
      expect(anonSdk.capture).toHaveBeenCalledWith('$pageview', expect.objectContaining({ screen: 'sign_in' }))
    })
    expect(anonSdk.reset).not.toHaveBeenCalled()
  })

  it('defers PostHog SDK initialization until session resolution queues identity, reset, or an event', async () => {
    const loadSdk = vi.fn(async () => fakePostHog() as any)
    const runtime = createAnalyticsRuntime({
      loadSdk,
      initialConfig: { apiKey: 'phc_test_lazy' },
      readPreference: () => true,
      writePreference: vi.fn(),
    })
    runtime.configure({ apiKey: 'phc_test_lazy' })
    await Promise.resolve()
    await Promise.resolve()

    expect(runtime.configured.value).toBe(true)
    expect(loadSdk).not.toHaveBeenCalled()

    runtime.resetIfIdentified()
    await vi.waitFor(() => {
      expect(loadSdk).toHaveBeenCalledTimes(1)
    })
  })

  it('re-applies opt-out after reset and drains pending reset even when opted out mid-load', async () => {
    // 1. Mid-load opt-out still resets stale persisted identity before later re-opt-in.
    const sdkMidLoad = fakePostHog({ distinctId: 'acc-stale', identified: true })
    const deferred = Promise.withResolvers<any>()
    let stored = true
    const runtimeMidLoad = createAnalyticsRuntime({
      loadSdk: vi.fn(() => deferred.promise),
      initialConfig: { apiKey: 'phc_test_midload' },
      readPreference: () => stored,
      writePreference: (value) => { stored = value },
    })

    runtimeMidLoad.resetIfIdentified()
    runtimeMidLoad.setEnabled(false)
    deferred.resolve(sdkMidLoad)
    await vi.waitFor(() => {
      expect(sdkMidLoad.init).toHaveBeenCalledTimes(1)
    })

    expect(sdkMidLoad.reset).toHaveBeenCalledTimes(1)
    expect(sdkMidLoad.has_opted_out_capturing()).toBe(true)
    expect(sdkMidLoad._isIdentified()).toBe(false)

    // Re-enabling analytics must not attribute events to the stale account.
    runtimeMidLoad.setEnabled(true)
    expect(sdkMidLoad.has_opted_out_capturing()).toBe(false)
    expect(sdkMidLoad._isIdentified()).toBe(false)
    expect(sdkMidLoad.capture).toHaveBeenCalledWith('analytics_preference_changed', expect.objectContaining({ enabled: true }))

    // 2. Calling resetIfIdentified() on an already-loaded opted-out SDK keeps it opted out.
    const sdkLoaded = fakePostHog({ distinctId: 'acc-1', identified: true })
    let stored2 = true
    const runtimeLoaded = createAnalyticsRuntime({
      loadSdk: vi.fn(async () => sdkLoaded as any),
      initialConfig: { apiKey: 'phc_test_loaded_optout' },
      readPreference: () => stored2,
      writePreference: (value) => { stored2 = value },
    })
    runtimeLoaded.identify('acc-1', 'one@example.test')
    await vi.waitFor(() => {
      expect(sdkLoaded.identify).toHaveBeenCalledTimes(1)
    })
    runtimeLoaded.setEnabled(false)
    expect(sdkLoaded.has_opted_out_capturing()).toBe(true)

    runtimeLoaded.resetIfIdentified()
    expect(sdkLoaded.reset).toHaveBeenCalledTimes(1)
    expect(sdkLoaded.has_opted_out_capturing()).toBe(true)
  })
})

describe('observed conversation turns', () => {
  function setup() {
    const sdk = fakePostHog()
    const runtime = createAnalyticsRuntime({
      initialConfig: { apiKey: 'fixture' },
      readPreference: () => true,
      writePreference() {},
      loadSdk: async () => sdk as any,
    })
    runtime.identify('account', '')
    return { sdk, runtime }
  }

  const run = {
    chatId: 'private-chat',
    chatExecution: { messageId: 'private-message' },
    provider: 'claude',
    status: 'running',
  } as ConversationExecution

  const timing = {
    queueMs: 2000,
    firstActivityMs: 3000,
    firstTextMs: 8000,
    executionMs: 1198000,
    totalMs: 1200000,
  }

  it('reports server timing once even if the first synchronized state is the completed turn', async () => {
    const { sdk, runtime } = setup()
    const done = { ...run, status: 'succeeded' as const, turnTiming: timing }
    runtime.observeTurn(done)
    runtime.turnSent(run.chatId, 'private-message')
    runtime.observeTurn({ ...done, chatId: 'different' })
    runtime.observeTurn(run)
    runtime.observeTurn({ ...run, status: 'cancelled' }, true)
    runtime.observeTurn(done)
    runtime.turnSent(run.chatId, 'private-message')
    runtime.observeTurn(done)
    await vi.waitFor(() => expect(sdk.capture).toHaveBeenCalledTimes(2))
    expect(sdk.capture).toHaveBeenNthCalledWith(1, 'conversation_first_response_received', expect.objectContaining({ coding_agent: 'claude', timing_source: 'server', latency_ms: 10000 }))
    expect(sdk.capture).toHaveBeenNthCalledWith(2, 'conversation_run_finished', expect.objectContaining({
      coding_agent: 'claude',
      status: 'succeeded',
      responded: true,
      timing_source: 'server',
      queue_ms: 2000,
      first_activity_ms: 3000,
      first_text_ms: 8000,
      execution_ms: 1198000,
      total_ms: 1200000,
    }))
    expect(JSON.stringify(sdk.capture.mock.calls)).not.toContain('private')
  })

  it('only reports the ACP family for a turn on a named instance', async () => {
    const { sdk, runtime } = setup()
    runtime.turnSent(run.chatId, 'private-message')
    runtime.observeTurn({
      ...run,
      provider: 'acp',
      status: 'failed',
      snapshot: { agent: { provider: 'acp', model: 'private-instance/private-model' } } as ConversationExecution['snapshot'],
    })
    await vi.waitFor(() => expect(sdk.capture).toHaveBeenCalledWith('conversation_run_finished', expect.objectContaining({ coding_agent: 'acp' })))
    expect(JSON.stringify(sdk.capture.mock.calls)).not.toContain('private')
  })

  it.each([
    { firstTextMs: 'private value' },
    { queueMs: -1 },
    { executionMs: 42.5 },
    { totalMs: Number.MAX_SAFE_INTEGER + 1 },
    { firstActivityMs: timing.executionMs + 1 },
    { queueMs: Number.MAX_SAFE_INTEGER },
  ])('drops malformed timing before analytics capture (%j)', async (invalid) => {
    const { sdk, runtime } = setup()
    runtime.turnSent(run.chatId, 'private-message')
    const turnTiming = { ...timing, ...invalid } as typeof timing
    runtime.observeTurn({ ...run, status: 'succeeded', turnTiming })
    await vi.waitFor(() => expect(sdk.capture).toHaveBeenCalled())
    expect(sdk.capture).toHaveBeenCalledTimes(1)
    expect(sdk.capture).toHaveBeenCalledWith('conversation_run_finished', expect.objectContaining({ timing_source: 'unavailable' }))
    expect(JSON.stringify(sdk.capture.mock.calls)).not.toContain('private')
  })

  it('distinguishes an older installation from a measured turn without a reply', async () => {
    const { sdk, runtime } = setup()
    runtime.turnSent(run.chatId, 'private-message')
    runtime.observeTurn({ ...run, status: 'succeeded' })
    runtime.turnSent(run.chatId, 'second')
    runtime.observeTurn({
      ...run,
      chatExecution: { ...run.chatExecution!, messageId: 'second' },
      status: 'failed',
      turnTiming: { ...timing, firstTextMs: undefined },
    })
    await vi.waitFor(() => expect(sdk.capture).toHaveBeenCalledTimes(2))
    expect(sdk.capture).toHaveBeenNthCalledWith(1, 'conversation_run_finished', expect.objectContaining({ timing_source: 'unavailable' }))
    expect(sdk.capture.mock.calls[0]![1]).not.toHaveProperty('responded')
    expect(sdk.capture).toHaveBeenNthCalledWith(2, 'conversation_run_finished', expect.objectContaining({ responded: false, status: 'failed' }))
  })

  it('forgets pending turns on opt-out, reset or account change', async () => {
    const { sdk, runtime } = setup()
    await vi.waitFor(() => expect(sdk.identify).toHaveBeenCalled())
    const done = { ...run, status: 'succeeded' as const, turnTiming: timing }
    runtime.turnSent(run.chatId, 'private-message')
    runtime.setEnabled(false)
    runtime.setEnabled(true)
    runtime.observeTurn(done)
    runtime.turnSent(run.chatId, 'private-message')
    runtime.reset()
    runtime.observeTurn(done)
    runtime.identify('account', '')
    runtime.turnSent(run.chatId, 'private-message')
    runtime.identify('other', '')
    runtime.observeTurn(done)
    expect(sdk.capture.mock.calls.flat()).not.toContain('conversation_first_response_received')
    expect(sdk.capture.mock.calls.flat()).not.toContain('conversation_run_finished')
  })
})
