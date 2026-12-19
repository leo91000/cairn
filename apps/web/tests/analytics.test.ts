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

function fakePostHog() {
  let optedOut = false
  return {
    init: vi.fn((_key: string, config?: { opt_out_capturing_by_default?: boolean }) => {
      optedOut = Boolean(config?.opt_out_capturing_by_default)
    }),
    capture: vi.fn(),
    identify: vi.fn(),
    reset: vi.fn(),
    has_opted_out_capturing: vi.fn(() => optedOut),
    opt_in_capturing: vi.fn(() => { optedOut = false }),
    opt_out_capturing: vi.fn(() => { optedOut = true }),
  }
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
  })

  it('normalizes router templates to closed screen names', () => {
    expect(normalizeAnalyticsScreen([{ path: '/' }])).toBe('fil')
    expect(normalizeAnalyticsScreen([{ path: '/chats/:id?' }], { id: 'chat-1' })).toBe('chat')
    expect(normalizeAnalyticsScreen([{ path: '/chats/:id?' }], {})).toBe('chats')
    expect(normalizeAnalyticsScreen([{ path: '/settings/:section(account|installation|sensitive)?' }], { section: 'account' })).toBe('settings_account')
    expect(normalizeAnalyticsScreen([{ path: '/agents/:id' }], { id: 'a1' })).toBe('agent_detail')
    expect(normalizeAnalyticsScreen([{ path: '/rules/:id/edit' }], { id: 'r1' })).toBe('rule_editor')
  })

  it('sanitizes PostHog built-in URL, session entry, set/set_once, and host properties', () => {
    const cleaned = sanitizePostHogProperties({
      $current_url: 'https://secret.cairn.build/chats/550e8400-e29b-41d4-a716-446655440000?token=xyz',
      $pathname: '/chats/550e8400-e29b-41d4-a716-446655440000',
      $session_entry_url: 'https://acme-secret.cairn.build/chats/550e8400-e29b-41d4-a716-446655440000?token=secret#frag',
      $session_entry_referrer: 'https://other-secret.cairn.build/chats/11111111-1111-1111-1111-111111111111',
      $session_entry_pathname: '/chats/550e8400-e29b-41d4-a716-446655440000',
      $session_entry_referring_domain: 'other-secret.cairn.build',
      $session_entry_host: 'acme-secret.cairn.build',
      $prev_pageview_pathname: '/agents/secret-agent-id',
      $initial_host: 'acme-secret.cairn.build',
      $initial_pathname: '/chats/550e8400-e29b-41d4-a716-446655440000',
      $host: 'secret.cairn.build',
      $referring_domain: 'secret.cairn.build',
      $title: 'Secret title',
      title: 'Secret Conversation Title',
      $set_once: {
        $initial_current_url: 'https://acme-secret.cairn.build/chats/550e8400-e29b-41d4-a716-446655440000',
        $initial_host: 'acme-secret.cairn.build',
        $initial_pathname: '/chats/550e8400-e29b-41d4-a716-446655440000',
        $initial_referring_domain: 'acme-secret.cairn.build',
      },
      coding_agent: 'claude',
    })
    expect(cleaned).toEqual({
      $current_url: '/chats/:id',
      $pathname: '/chats/:id',
      $session_entry_url: '/chats/:id',
      $session_entry_referrer: '/chats/:id',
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
    runtimeWithOrder.track('agent_created', { coding_agent: 'claude' })
    expect(sdk.capture).not.toHaveBeenCalled()

    // Reset clears identified user on sign-out.
    runtimeWithOrder.reset()
    expect(sdk.reset).toHaveBeenCalledTimes(1)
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
    const runtime = createAnalyticsRuntime({
      loadSdk: vi.fn(async () => sdk as any),
      initialConfig: { apiKey: 'phc_test_route' },
      readPreference: () => true,
      writePreference: vi.fn(),
      buildId: 'test-build',
    })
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
})
