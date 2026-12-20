import {
  afterEach,
  beforeEach,
  expect,
  it,
  vi,
} from 'vitest'
import { effectScope } from 'vue'

vi.mock('../src/installation-transport', () => ({
  InstallationTransport: class {
    start() {}
    stop() {}
    availabilityChanged() {}
    request(_path: string, url: string, options: RequestInit) { return fetch(url, options) }
  },
}))
vi.mock('../src/history-cache', () => ({ clearHistoryCache: async () => {} }))

const request = vi.fn()
let workspace: ReturnType<typeof effectScope>
let client: typeof import('../src/api')

beforeEach(async () => {
  workspace = effectScope()
  vi.resetModules()
  vi.useFakeTimers()
  request.mockReset()
  vi.stubGlobal('fetch', request)
  client = await import('../src/api')
  Object.assign(client.state, {
    installationId: 'first',
    accountId: 'owner',
    csrf: 'fixture',
    authenticated: true,
    ready: true,
  })
})
afterEach(() => {
  workspace.stop()
  client.state.authenticated = false
  vi.clearAllTimers()
  vi.useRealTimers()
  vi.unstubAllGlobals()
})

function json(value: unknown, status = 200) {
  return new Response(JSON.stringify(value), { status, headers: { 'Content-Type': 'application/json' } })
}

function successful(url: string) {
  if (url.endsWith('/agents'))
    return json({ agents: [] })
  if (url.endsWith('/projects'))
    return json({ projects: [] })
  if (url.endsWith('/mcps'))
    return json({ mcps: [] })
  if (url.endsWith('/usable-agents'))
    return json({ agentIds: [] })
  return json(url.endsWith('/overview') || url.endsWith('/settings') ? {} : [])
}

it('keeps failed reads quiet and loads their data automatically after a shared recovery probe', async () => {
  let down = true
  request.mockImplementation((url: string) => down ? json({ error: 'Installation busy.' }, 503) : successful(url))
  const settings = client.api('/settings')
  const audit = client.api('/audit')
  await vi.advanceTimersByTimeAsync(0)
  expect(client.state.connectionLost).toBe(true)
  expect(client.state.error).toBe('')
  down = false
  await vi.advanceTimersByTimeAsync(1000)
  await expect(settings).resolves.toEqual({})
  await expect(audit).resolves.toEqual([])
  expect(client.state.connectionLost).toBe(false)
  expect(request.mock.calls.filter(([url]) => url.endsWith('/overview'))).toHaveLength(1)
  expect(request.mock.calls.filter(([url]) => url.endsWith('/settings'))).toHaveLength(2)
})

it('does not replay a failed mutation and reports it through a short toast', async () => {
  request.mockImplementation((url: string, options: RequestInit) => options.method === 'POST'
    ? json({ error: 'Installation unavailable' }, 503)
    : successful(url))
  await expect(client.api('/tasks', { method: 'POST', body: '{}' })).rejects.toMatchObject({ message: '' })
  expect(client.state.toast).toBe('Connection unavailable. Please try again.')
  expect(client.state.connectionLost).toBe(true)
  await vi.advanceTimersByTimeAsync(1000)
  expect(client.state.connectionLost).toBe(false)
  expect(request.mock.calls.filter(([, options]) => options.method === 'POST')).toHaveLength(1)
})

it.each(['network', 'proxy', 'json-null'])('recovers a %s failure without a Cairn error body', async (kind) => {
  request.mockImplementationOnce(() => kind === 'network'
    ? Promise.reject(new TypeError('Failed to fetch'))
    : kind === 'proxy'
      ? new Response('<h1>Bad gateway</h1>', { status: 502 })
      : json(null, 503))
  request.mockImplementation((url: string) => successful(url))
  const result = client.api('/settings')
  await vi.advanceTimersByTimeAsync(0)
  expect(client.state.connectionLost).toBe(true)
  await vi.advanceTimersByTimeAsync(1000)
  await expect(result).resolves.toEqual({})
  expect(client.state.connectionLost).toBe(false)
})

it('preserves genuine application errors without starting recovery', async () => {
  request.mockResolvedValue(json({ error: 'GitHub unavailable' }, 503))
  await expect(client.api('/projects')).rejects.toMatchObject({ message: 'GitHub unavailable', status: 503 })
  expect(client.state.connectionLost).toBe(false)
  expect(vi.getTimerCount()).toBe(0)
})

it.each(['', '<h1>Too many requests</h1>'])('retries a plugin status read with an unparsable 429 body %j', async (body) => {
  const { pluginRequest } = await import('../src/plugin-operations')
  const page = { items: [], nextPage: null }
  request
    .mockResolvedValueOnce(json({ operation: 'job' }, 202))
    .mockResolvedValueOnce(new Response(body, { status: 429 }))
    .mockResolvedValueOnce(json({ state: 'completed', result: { kind: 'resourcePage', page } }))

  const result = pluginRequest('/resource', { method: 'POST' })
  await Promise.all([expect(result).resolves.toEqual(page), vi.advanceTimersByTimeAsync(1000)])

  expect(request.mock.calls.map(([url, options]) => [url, options.method])).toEqual([
    ['/api/installations/first/api/resource', 'POST'],
    ['/api/installations/first/api/plugins/packages/operations/job', 'GET'],
    ['/api/installations/first/api/plugins/packages/operations/job', 'GET'],
  ])
  expect(client.state.connectionLost).toBe(false)
})

it('cancels a pending read immediately while the shared connection probe can continue', async () => {
  request.mockResolvedValueOnce(json({ error: 'Installation unavailable' }, 503))
  request.mockImplementation((url: string) => successful(url))
  const controller = new AbortController()
  const result = client.api('/settings', { signal: controller.signal })
  const rejected = expect(result).rejects.toMatchObject({ name: 'AbortError' })
  await vi.advanceTimersByTimeAsync(0)
  controller.abort()
  await rejected
  await vi.advanceTimersByTimeAsync(1000)
  expect(request.mock.calls.filter(([url]) => url.endsWith('/settings'))).toHaveLength(1)
})

it('cancels old recovery and starts a separate probe after switching installations', async () => {
  let down = true
  request.mockImplementation((url: string) => down ? json({ error: 'Installation unavailable' }, 503) : successful(url))
  const first = client.api('/settings')
  const firstRejected = expect(first).rejects.toMatchObject({ message: '' })
  await vi.advanceTimersByTimeAsync(0)
  client.state.installationId = 'second'
  await firstRejected
  const second = client.api('/settings')
  await vi.advanceTimersByTimeAsync(0)
  down = false
  await vi.advanceTimersByTimeAsync(1000)
  await expect(second).resolves.toEqual({})
  expect(client.state.connectionLost).toBe(false)
  expect(request.mock.calls.filter(([url]) => url.includes('/first/') && url.endsWith('/overview'))).toHaveLength(0)
  expect(request.mock.calls.filter(([url]) => url.includes('/second/') && url.endsWith('/overview'))).toHaveLength(1)
})

it('preserves account-only failures without probing an absent installation', async () => {
  client.state.installationId = ''
  const failure = new TypeError('Failed to fetch')
  request.mockRejectedValueOnce(failure)
  await expect(client.accountApi('/options')).rejects.toBe(failure)
  expect(client.state.connectionLost).toBe(false)
  expect(request).toHaveBeenCalledTimes(1)
  expect(request.mock.calls[0][0]).toBe('/api/account/options')
  expect(vi.getTimerCount()).toBe(0)
})

it('keeps retries bounded when one list stays unavailable while probes succeed', async () => {
  let down = true
  request.mockImplementation((url: string) => down && url.endsWith('/agents')
    ? json({ error: 'Installation busy.' }, 503)
    : successful(url))
  const result = client.api('/agents')
  await vi.advanceTimersByTimeAsync(0)
  for (let probe = 1; probe <= 3; probe++) {
    await vi.advanceTimersByTimeAsync(1000)
    expect(request.mock.calls.filter(([url]) => url.endsWith('/agents'))).toHaveLength(probe + 1)
  }

  expect(request.mock.calls.filter(([url]) => url.endsWith('/projects'))).toHaveLength(0)
  down = false
  await vi.advanceTimersByTimeAsync(1000)
  await expect(result).resolves.toEqual({ agents: [] })
})

it('reconciles an uncertain mutation once even if a list needs several recovery probes', async () => {
  let down = true
  request.mockImplementation((url: string, options: RequestInit) => options.method === 'POST' || (down && url.endsWith('/agents'))
    ? json({ error: 'Installation busy.' }, 503)
    : successful(url))
  await expect(client.api('/tasks', { method: 'POST', body: '{}' })).rejects.toMatchObject({ message: '' })
  for (let probe = 1; probe <= 3; probe++) {
    await vi.advanceTimersByTimeAsync(1000)
    expect(request.mock.calls.filter(([url]) => url.endsWith('/agents'))).toHaveLength(probe)
  }

  expect(request.mock.calls.filter(([url]) => url.endsWith('/projects'))).toHaveLength(1)
  expect(request.mock.calls.filter(([, options]) => options.method === 'POST')).toHaveLength(1)
  down = false
  await vi.advanceTimersByTimeAsync(1000)
  expect(client.state.connectionLost).toBe(false)
})

it('keeps the failed-action toast when the real read marker reports its quiet error', async () => {
  request.mockImplementation((url: string, options: RequestInit) => options.method === 'POST'
    ? json({ error: 'Installation unavailable' }, 503)
    : successful(url))
  const { markRead, localReads } = await import('../src/reads')
  await markRead([{ key: 'chat:fixture', at: 123 }])
  expect(localReads['chat:fixture']).toBeUndefined()
  expect(client.state.toast).toBe('Connection unavailable. Please try again.')
  await vi.advanceTimersByTimeAsync(4500)
  expect(client.state.toast).toBe('')
  expect(request.mock.calls.filter(([, options]) => options.method === 'POST')).toHaveLength(1)
})

it.each(['Installation request timed out.', 'Installation response timed out.'])('recovers the dispatcher deadline response %s', async (message) => {
  request.mockResolvedValueOnce(json({ error: message }, 504))
  request.mockImplementation((url: string) => successful(url))
  const result = client.api('/settings')
  await vi.advanceTimersByTimeAsync(0)
  expect(client.state.connectionLost).toBe(true)
  await vi.advanceTimersByTimeAsync(1000)
  await expect(result).resolves.toEqual({})
  expect(client.state.connectionLost).toBe(false)
})

it('recovers pending reads even after the availability poll marked the installation offline', async () => {
  client.state.installationOnline = false
  request.mockRejectedValueOnce(new TypeError('Failed to fetch'))
  request.mockImplementation((url: string) => successful(url))
  const result = client.api('/settings')
  await vi.advanceTimersByTimeAsync(0)
  expect(client.state.connectionLost).toBe(true)
  expect(client.state.error).toBe('')
  client.state.installationOnline = true
  await vi.advanceTimersByTimeAsync(1000)
  await expect(result).resolves.toEqual({})
  expect(client.state.connectionLost).toBe(false)
  expect(request.mock.calls.filter(([url]) => url.endsWith('/settings'))).toHaveLength(2)
})

it('recovers Beacon account reads independently while installation recovery is still pending', async () => {
  let down = true
  let firstAccountRead = true
  request.mockImplementation((url: string) => {
    if (url.endsWith('/account/notifications')) {
      if (firstAccountRead) {
        firstAccountRead = false
        throw new TypeError('Failed to fetch')
      }

      return json({ publicKey: 'fixture' })
    }

    if (url.endsWith('/account/session'))
      return json({ authenticated: true })
    return down ? json({ error: 'Installation unavailable' }, 503) : successful(url)
  })
  const settings = client.api('/settings')
  const notifications = client.accountApi('/notifications')
  await vi.advanceTimersByTimeAsync(1000)
  await expect(notifications).resolves.toEqual({ publicKey: 'fixture' })
  expect(client.state.connectionLost).toBe(true)
  expect(request.mock.calls.filter(([url]) => url.endsWith('/account/session'))).toHaveLength(1)
  expect(request.mock.calls.filter(([url]) => url.endsWith('/account/notifications'))).toHaveLength(2)
  expect(request.mock.calls.filter(([url]) => url.endsWith('/settings'))).toHaveLength(1)
  down = false
  await vi.advanceTimersByTimeAsync(2000)
  await expect(settings).resolves.toEqual({})
  expect(client.state.connectionLost).toBe(false)
})

it.each(['workspace', 'page'])('keeps newer MCP connection state from a %s load when an older workspace refresh finishes later', async (source) => {
  const agents = Promise.withResolvers<Response>()
  let agentReads = 0
  let mcpReads = 0
  request.mockImplementation((url: string) => {
    if (url.endsWith('/agents'))
      return ++agentReads === 1 ? agents.promise : json([])
    if (url.endsWith('/mcps'))
      return json({ mcps: [{ id: 'fixture-mcp', state: ++mcpReads === 1 ? 'needs-auth' : 'connected' }] })
    return successful(url)
  })
  const older = client.refresh()
  await vi.advanceTimersByTimeAsync(0)
  await (source === 'workspace' ? client.refresh() : client.refreshMcps())
  expect(client.state.mcps[0].state).toBe('connected')
  agents.resolve(json([]))
  await older
  expect(client.state.mcps[0].state).toBe('connected')
})

it('ignores an older MCP response that arrives after the page reload', async () => {
  const olderResponse = Promise.withResolvers<Response>()
  request.mockReturnValueOnce(olderResponse.promise)
  request.mockResolvedValue(json({ mcps: [{ id: 'fixture-mcp', state: 'connected' }] }))
  const older = client.refreshMcps()
  await client.refreshMcps()
  olderResponse.resolve(json({ mcps: [{ id: 'fixture-mcp', state: 'needs-auth' }] }))
  await older
  expect(client.state.mcps[0].state).toBe('connected')
})

it('applies a successful MCP response when the newer request failed', async () => {
  client.state.installationRole = 'owner'
  const olderResponse = Promise.withResolvers<Response>()
  request.mockReturnValueOnce(olderResponse.promise)
  request.mockResolvedValueOnce(json({ error: 'Too many requests' }, 429))
  const older = client.refreshMcps()
  await expect(client.refreshMcps()).rejects.toMatchObject({ status: 429 })
  olderResponse.resolve(json({ mcps: [{ id: 'fixture-mcp', state: 'connected' }] }))
  await older
  expect(client.state.mcps).toEqual([{ id: 'fixture-mcp', state: 'connected' }])
})

it('ignores a pre-delete MCP list even when the subsequent read fails', async () => {
  client.state.installationRole = 'owner'
  const list = { mcps: [{ id: 'fixture-mcp', state: 'connected' }] }
  request.mockResolvedValueOnce(json(list))
  await client.refreshMcps()
  const delayed = Promise.withResolvers<Response>()
  request.mockReturnValueOnce(delayed.promise)
  request.mockResolvedValueOnce(json({ error: 'Too many requests' }, 429))
  const previous = client.refreshMcps()
  client.fenceMcpRefresh()
  client.state.mcps = []
  await expect(client.refreshMcps()).rejects.toMatchObject({ status: 429 })
  delayed.resolve(json(list))
  await previous
  expect(client.state.mcps).toEqual([])
})

it.each(['installation', 'account', 'sign-out'])('ignores an MCP response after changing %s', async (change) => {
  const response = Promise.withResolvers<Response>()
  request.mockReturnValue(response.promise)
  const pending = client.refreshMcps()
  if (change === 'installation')
    client.state.installationId = 'second'
  else if (change === 'account')
    client.state.accountId = 'second-owner'
  else
    client.state.signingOut = true
  response.resolve(json({ mcps: [{ id: 'fixture-mcp', state: 'connected' }] }))
  await pending
  expect(client.state.mcps).toEqual([])
})

it('does not request owner MCP connections for a member', async () => {
  client.state.installationRole = 'member'
  await client.refreshMcps()
  expect(request).not.toHaveBeenCalled()
  expect(client.state.mcps).toEqual([])
})

it('shows recovered agents even if another workspace list failed during the outage', async () => {
  const agents = [{ id: 'existing' }]
  let down = true
  request.mockImplementation((url: string) => {
    if (url.endsWith('/agents'))
      return down ? json({ error: 'Installation unavailable' }, 503) : json({ agents })
    if (url.endsWith('/mcps'))
      return json({ error: 'Too many requests' }, 429)
    return successful(url)
  })

  await expect(client.refresh()).rejects.toMatchObject({ status: 429 })
  await vi.advanceTimersByTimeAsync(0)
  expect(client.state.connectionLost).toBe(true)
  down = false
  await vi.advanceTimersByTimeAsync(1000)
  expect(client.state.connectionLost).toBe(false)
  expect(request.mock.calls.filter(([url]) => url.endsWith('/agents'))).toHaveLength(2)
  expect(client.state.agents).toEqual(agents)
})

it('reloads a mounted workspace after reauthentication and ignores the previous session’s late replies', async () => {
  const previous = Promise.withResolvers<Response>()
  const agents = [{ id: 'new' }]
  request.mockImplementation((url: string) => {
    if (url.endsWith('/agents'))
      return client.state.csrf === 'fixture' ? previous.promise : json({ agents })
    return successful(url)
  })

  workspace.run(client.useWorkspaceRefresh)
  await vi.advanceTimersByTimeAsync(0)
  expect(client.listStatus.agents.phase).toBe('loading')
  client.state.csrf = 'renewed'
  await vi.advanceTimersByTimeAsync(0)
  expect(client.state.agents).toEqual(agents)
  expect(client.listStatus.agents.phase).toBe('ready')

  previous.resolve(json({ error: 'Old session' }, 401))
  await vi.advanceTimersByTimeAsync(0)
  expect(client.state.authenticated).toBe(true)
  expect(client.listStatus.agents.phase).toBe('ready')
  expect(client.state.workspaceLoaded).toBe(true)
})

it('reloads all lists after an offline installation comes back and keeps newer results', async () => {
  const previous = Promise.withResolvers<Response>()
  let online = false
  request.mockImplementation((url: string) => {
    if (url.endsWith('/projects') && !online)
      return previous.promise
    if (online) {
      for (const key of ['agents', 'projects', 'mcps']) {
        if (url.endsWith(`/${key}`))
          return json({ [key]: [{ id: key }] })
      }

      if (url.endsWith('/skills'))
        return json([{ name: 'review' }])
    }

    return successful(url)
  })

  client.state.installationOnline = false
  workspace.run(client.useWorkspaceRefresh)
  client.state.installationOnline = true
  await vi.advanceTimersByTimeAsync(0)
  expect(client.listStatus.agents.phase).toBe('ready')
  expect(client.state.agents).toEqual([])
  client.state.installationOnline = false
  await vi.advanceTimersByTimeAsync(0)
  client.checkResourceList('agents')
  expect(client.listStatus.agents.phase).toBe('loading')
  online = true
  client.state.installationOnline = true
  await vi.advanceTimersByTimeAsync(0)
  previous.resolve(json({ projects: [] }))
  await vi.advanceTimersByTimeAsync(0)

  expect(client.state.agents).toEqual([{ id: 'agents' }])
  expect(client.state.projects).toEqual([{ id: 'projects' }])
  expect(client.state.mcps).toEqual([{ id: 'mcps' }])
  expect(client.state.skills).toEqual([{ name: 'review' }])
})

it('refreshes settled lists once when a probe succeeds and joins the pending reads', async () => {
  let down = true
  request.mockImplementation((url: string) => {
    if (url.endsWith('/agents') && down)
      return json({ error: 'Installation unavailable' }, 503)
    return successful(url)
  })
  workspace.run(client.useWorkspaceRefresh)
  await vi.advanceTimersByTimeAsync(3000)
  expect(request.mock.calls.filter(([url]) => url.endsWith('/agents'))).toHaveLength(4)
  expect(request.mock.calls.filter(([url]) => url.endsWith('/projects'))).toHaveLength(2)
  expect(client.state.connectionLost).toBe(true)
  expect(client.listStatus.agents.phase).toBe('loading')
  expect(client.listStatus.projects.phase).toBe('ready')
  expect(client.listStatus.mcps.phase).toBe('ready')
  down = false
  await vi.advanceTimersByTimeAsync(1000)
  expect(client.state.workspaceLoaded).toBe(true)
})

it('clears the previous account’s lists and only reloads those available to a member', async () => {
  request.mockImplementation((url: string) => url.endsWith('/mcps') ? json({ mcps: [{ id: 'private' }] }) : successful(url))
  workspace.run(client.useWorkspaceRefresh)
  await vi.advanceTimersByTimeAsync(0)
  expect(client.state.mcps).toHaveLength(1)

  client.state.authenticated = false
  expect(client.state.mcps).toEqual([])
  expect(client.state.workspaceLoaded).toBe(false)
  request.mockClear()
  client.state.accountId = 'member'
  client.state.installationRole = 'member'
  client.state.authenticated = true
  await vi.advanceTimersByTimeAsync(0)
  expect(request.mock.calls.some(([url]) => url.endsWith('/mcps'))).toBe(false)
  expect(client.state.usableAgents).toEqual([])
  expect(client.state.workspaceLoaded).toBe(true)
})

it('checks a cached empty list on entry and shares the read until it succeeds', async () => {
  const agents = [{ id: 'existing' }]
  request.mockResolvedValueOnce(json({ agents: [] })).mockResolvedValueOnce(json({ agents }))
  await client.refreshAgentList()
  expect(client.listStatus.agents.phase).toBe('ready')
  client.checkResourceList('agents')
  client.checkResourceList('agents')
  expect(client.listStatus.agents.phase).toBe('loading')
  await vi.advanceTimersByTimeAsync(0)
  expect(client.state.agents).toEqual(agents)
  expect(request).toHaveBeenCalledTimes(2)
})

it('still signs out on a current session’s 401', async () => {
  request.mockResolvedValueOnce(json({ error: 'Expired' }, 401))
  await expect(client.refreshAgentList()).rejects.toMatchObject({ status: 401 })
  expect(client.state.authenticated).toBe(false)
})

it('keeps workspace sessions through a failed sign-out and drops them once it completes', async () => {
  const workspaces = await import('../src/reply-workspace')
  const partition = {
    installationId: 'first',
    accountId: 'owner',
    role: 'owner',
    chatId: 'c',
    messageId: 'm',
    blockId: 'b',
    revision: 'r',
  }
  const session = workspaces.replyWorkspace(partition, {
    program: () => '{}',
    interactive: () => '{}',
    request: async () => ({}),
    storage: () => undefined,
  })
  request.mockResolvedValueOnce(json({ error: 'Unavailable' }, 500))
  const failed = client.logoutAccount()
  // Still signing out: the mounted panel keeps its session.
  expect(client.state.signingOut).toBe(true)
  expect(workspaces.peekReplyWorkspace(partition)).toBe(session)
  await expect(failed).rejects.toThrow('Unable to sign out')
  expect(client.state.authenticated).toBe(true)
  expect(workspaces.peekReplyWorkspace(partition)).toBe(session)

  request.mockResolvedValueOnce(json({}))
  await client.logoutAccount()
  expect(client.state.authenticated).toBe(false)
  expect(workspaces.peekReplyWorkspace(partition)).toBeUndefined()
})

it('keeps the retry prompt when a pre-outage empty response arrives after a failed reload', async () => {
  const previous = Promise.withResolvers<Response>()
  request.mockReturnValueOnce(previous.promise)
  request.mockResolvedValueOnce(json({ error: 'Could not load agents' }, 500))
  const pending = client.refreshAgentList()
  await expect(client.refreshAgentList()).rejects.toMatchObject({ status: 500 })
  previous.resolve(json({ agents: [] }))
  await pending
  expect(client.listStatus.agents).toEqual({ phase: 'error', message: 'Could not load agents' })
})

it('replaces an outstanding pre-outage read when a different list reconnects', async () => {
  const previous = Promise.withResolvers<Response>()
  const agents = [{ id: 'existing' }]
  let down = true
  request.mockImplementation((url: string) => {
    if (url.endsWith('/agents'))
      return down ? previous.promise : json({ agents })
    if (url.endsWith('/projects') && down)
      return json({ error: 'Installation unavailable' }, 503)
    return successful(url)
  })

  workspace.run(client.useWorkspaceRefresh)
  await vi.advanceTimersByTimeAsync(0)
  expect(client.state.connectionLost).toBe(true)
  down = false
  await vi.advanceTimersByTimeAsync(1000)
  expect(client.state.agents).toEqual(agents)

  previous.resolve(json({ agents: [] }))
  await vi.advanceTimersByTimeAsync(0)
  expect(client.state.agents).toEqual(agents)
})

it('rechecks settled lists after another outage during recovery', async () => {
  let probes = 0
  request.mockImplementation((url: string) => {
    if (url.endsWith('/overview'))
      probes++
    if (url.endsWith('/projects') && probes < 2)
      return json({ error: 'Installation unavailable' }, 503)
    if (url.endsWith('/agents'))
      return probes < 2 ? json({ error: 'Try later' }, 500) : json({ agents: [{ id: 'existing' }] })
    return successful(url)
  })

  workspace.run(client.useWorkspaceRefresh)
  await vi.advanceTimersByTimeAsync(2000)
  expect(client.state.connectionLost).toBe(false)
  expect(client.state.agents).toEqual([{ id: 'existing' }])
  expect(client.listStatus.agents.phase).toBe('ready')
})

it('refreshes healthy lists on a second outage even while one endpoint keeps retrying', async () => {
  let available = false
  let projectsDown = true
  request.mockImplementation((url: string) => {
    if ((url.endsWith('/projects') && projectsDown) || (url.endsWith('/settings') && !available))
      return json({ error: 'Installation unavailable' }, 503)
    if (url.endsWith('/agents') && available)
      return json({ agents: [{ id: 'existing' }] })
    return successful(url)
  })

  workspace.run(client.useWorkspaceRefresh)
  await vi.advanceTimersByTimeAsync(1000)
  const settings = client.api('/settings')
  await vi.advanceTimersByTimeAsync(0)
  available = true
  await vi.advanceTimersByTimeAsync(1000)
  await settings
  expect(client.state.agents).toEqual([{ id: 'existing' }])

  projectsDown = false
  await vi.advanceTimersByTimeAsync(1000)
  expect(client.state.workspaceLoaded).toBe(true)
})

it('keeps the open MCP visible during session renewal even when reloading fails', async () => {
  const mcps = [{ id: 'editing' }]
  request.mockImplementation((url: string) => {
    if (url.endsWith('/mcps'))
      return client.state.csrf === 'fixture' ? json({ mcps }) : json({ error: 'Try later' }, 500)
    return successful(url)
  })
  workspace.run(client.useWorkspaceRefresh)
  await vi.advanceTimersByTimeAsync(0)
  client.state.csrf = 'renewed'
  expect(client.state.mcps).toEqual(mcps)
  await vi.advanceTimersByTimeAsync(0)
  expect(client.listStatus.mcps.phase).toBe('error')
  expect(client.state.mcps).toEqual(mcps)
})

it('refreshes after a successful probe even when the original read was cancelled', async () => {
  let available = false
  request.mockImplementation((url: string) => {
    if (url.endsWith('/settings'))
      return json({ error: 'Installation unavailable' }, 503)
    if (url.endsWith('/agents') && available)
      return json({ agents: [{ id: 'existing' }] })
    return successful(url)
  })

  workspace.run(client.useWorkspaceRefresh)
  await vi.advanceTimersByTimeAsync(0)
  const controller = new AbortController()
  const pending = client.api('/settings', { signal: controller.signal })
  const rejected = expect(pending).rejects.toMatchObject({ name: 'AbortError' })
  await vi.advanceTimersByTimeAsync(0)
  controller.abort()
  await rejected
  available = true
  await vi.advanceTimersByTimeAsync(1000)
  expect(client.state.agents).toEqual([{ id: 'existing' }])
  expect(request.mock.calls.filter(([url]) => url.endsWith('/settings'))).toHaveLength(1)
})

it('bounds retries when two lists are unavailable at different speeds', async () => {
  let down = true
  request.mockImplementation(async (url: string) => {
    if (url.endsWith('/projects'))
      await new Promise(resolve => setTimeout(resolve, 1500))
    if (down && (url.endsWith('/projects') || url.endsWith('/agents')))
      return json({ error: 'Installation unavailable' }, 503)
    return successful(url)
  })

  workspace.run(client.useWorkspaceRefresh)
  await vi.advanceTimersByTimeAsync(10000)
  const reads = (path: string) => request.mock.calls.filter(([url]) => url.endsWith(path)).length
  expect(reads('/projects')).toBeLessThanOrEqual(7)
  expect(reads('/agents')).toBe(11)
  expect(reads('/skills')).toBeLessThanOrEqual(3)
  down = false
  await vi.advanceTimersByTimeAsync(5000)
  expect(client.state.workspaceLoaded).toBe(true)
})

it('lets a post-save refresh follow the successful replacement after going back online', async () => {
  let down = false
  request.mockImplementation((url: string) => down
    ? json({ error: 'Installation unavailable' }, 503)
    : successful(url))
  client.state.installationOnline = true
  workspace.run(client.useWorkspaceRefresh)
  await vi.advanceTimersByTimeAsync(0)

  down = true
  const saved = expect(client.refresh()).resolves.toBeUndefined()
  await vi.advanceTimersByTimeAsync(0)
  expect(client.state.connectionLost).toBe(true)
  client.state.installationOnline = false
  await vi.advanceTimersByTimeAsync(0)
  down = false
  client.state.installationOnline = true
  await Promise.all([saved, vi.advanceTimersByTimeAsync(1000)])
  expect(client.state.workspaceLoaded).toBe(true)
})

it('checks reachable lists even when the browser still reports offline', async () => {
  const events = new EventTarget()
  vi.stubGlobal('window', events)
  vi.stubGlobal('navigator', { onLine: false })
  client.state.installationOnline = true
  request.mockImplementation(successful)

  workspace.run(client.useWorkspaceRefresh)
  await vi.advanceTimersByTimeAsync(0)
  expect(client.listStatus.agents.phase).toBe('ready')

  events.dispatchEvent(new Event('offline'))
  expect(client.listStatus.agents.phase).toBe('error')
  client.checkResourceList('agents')
  await vi.advanceTimersByTimeAsync(0)
  expect(client.listStatus.agents.phase).toBe('ready')

  client.state.installationOnline = false
  await vi.advanceTimersByTimeAsync(0)
  client.state.installationOnline = true
  await vi.advanceTimersByTimeAsync(0)
  expect(request.mock.calls.filter(([url]) => url.endsWith('/agents'))).toHaveLength(3)
  expect(client.listStatus.agents.phase).toBe('ready')
})

it('abandons a stalled recovery probe and retries a shared read before a 75 second network timeout', async () => {
  let probe: AbortSignal | undefined
  request.mockRejectedValueOnce(new TypeError('offline'))
  request.mockImplementationOnce((_url: string, options: RequestInit) => new Promise((_resolve, reject) => {
    probe = options.signal!
    probe.addEventListener('abort', () => reject(probe!.reason))
  }))
  request.mockImplementation((url: string) => successful(url))

  const result = client.api('/settings')
  await vi.advanceTimersByTimeAsync(1000)
  expect(client.state.connectionLost).toBe(true)
  expect(probe?.aborted).toBe(false)
  await vi.advanceTimersByTimeAsync(12000)
  expect(probe?.aborted).toBe(true)
  expect(client.state.connectionLost).toBe(false)
  await expect(result).resolves.toEqual({})
})
