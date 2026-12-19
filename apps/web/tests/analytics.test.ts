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
  sanitizePostHogProperties,
} from '../src/analytics'

function fakePostHog() {
  return {
    init: vi.fn(),
    capture: vi.fn(),
    identify: vi.fn(),
    reset: vi.fn(),
    opt_in_capturing: vi.fn(),
    opt_out_capturing: vi.fn(),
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
  })

  it('normalizes router templates to closed screen names', () => {
    expect(normalizeAnalyticsScreen([{ path: '/' }])).toBe('fil')
    expect(normalizeAnalyticsScreen([{ path: '/chats/:id?' }], { id: 'chat-1' })).toBe('chat')
    expect(normalizeAnalyticsScreen([{ path: '/chats/:id?' }], {})).toBe('chats')
    expect(normalizeAnalyticsScreen([{ path: '/settings/:section(account|installation|sensitive)?' }], { section: 'account' })).toBe('settings_account')
    expect(normalizeAnalyticsScreen([{ path: '/agents/:id' }], { id: 'a1' })).toBe('agent_detail')
    expect(normalizeAnalyticsScreen([{ path: '/rules/:id/edit' }], { id: 'r1' })).toBe('rule_editor')
  })

  it('sanitizes PostHog built-in URL and host properties', () => {
    const cleaned = sanitizePostHogProperties({
      $current_url: 'https://secret.cairn.build/chats/550e8400-e29b-41d4-a716-446655440000?token=xyz',
      $pathname: '/chats/550e8400-e29b-41d4-a716-446655440000',
      $host: 'secret.cairn.build',
      $referring_domain: 'secret.cairn.build',
      coding_agent: 'claude',
    })
    expect(cleaned).toEqual({
      $current_url: '/chats/:id',
      $pathname: '/chats/:id',
      coding_agent: 'claude',
    })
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
      disable_external_dependency_loading: true,
      persistence: 'localStorage',
    }))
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

    // Opt-out captures the toggle event, calls opt_out_capturing, and suppresses further events.
    sdk.capture.mockClear()
    runtime.setEnabled(false)
    expect(stored).toBe(false)
    expect(sdk.capture).toHaveBeenCalledWith('analytics_preference_changed', expect.objectContaining({ enabled: false }))
    expect(sdk.opt_out_capturing).toHaveBeenCalledTimes(1)

    sdk.capture.mockClear()
    runtime.track('agent_created', { coding_agent: 'claude' })
    expect(sdk.capture).not.toHaveBeenCalled()

    // Reset clears identified user on sign-out.
    runtime.reset()
    expect(sdk.reset).toHaveBeenCalledTimes(1)
  })
})
