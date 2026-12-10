import { createHash } from 'node:crypto'
import formbody from '@fastify/formbody'
import { toNodeHandler } from '@modelcontextprotocol/node'
import { createMcpHandler, McpServer } from '@modelcontextprotocol/server'
import Fastify from 'fastify'
import { z } from 'zod'

export async function mcpProvider(options: {
  clientSecret?: string
  beforeAuthorize?: () => Promise<void>
  beforeToolsList?: () => Promise<void>
  perToolAuthorization?: boolean
  dynamicRegistration?: boolean
  clientMetadata?: boolean
  authorizationServer?: () => string | undefined
  refusal?: string
  tokenRefusal?: string
  advertisePkce?: boolean
  refuseWithoutCallback?: () => boolean
  resourceMetadata?:
    | 'advertised'
    | 'advertised-bare-origin'
    | 'advertised-root-slash'
    | 'query'
    | 'unadvertised-query'
    | 'root'
    | 'root-query'
    | 'unadvertised-root-query'
    | 'root-fallback'
    | 'root-fallback-slash'
    | 'unadvertised-root-fallback'
    | 'unadvertised-root-slash'
    | 'unadvertised-root-bare'
    | 'unadvertised-path-slash'
    | 'unadvertised-path-alias'
    | 'double-path-slash'
    | 'enclosing-resource'
    | 'sibling-resource'
    | 'different-spelling'
    | 'different-authority'
} = {}) {
  // The manager outlives this fixture and can retain HTTP/SSE connections.
  // Closing the provider must also close those sockets, without waiting for the client.
  const app = Fastify({ forceCloseConnections: true })
  await app.register(formbody)
  let origin = ''
  let challenge = ''
  let accessToken = 'fixture-access-token'
  let refreshes = 0
  let exchanges = 0
  let registrations = 0
  let registeredRedirects: string[] = []
  let selectedClient = ''
  const metadataRoot = '/.well-known/oauth-protected-resource'
  const rootSlash = options.resourceMetadata?.endsWith('root-slash')
  const rootBare = options.resourceMetadata === 'unadvertised-root-bare'
  const fallbackWithSlash = options.resourceMetadata === 'root-fallback-slash'
  const rootFallback = options.resourceMetadata?.endsWith('root-fallback') || fallbackWithSlash
  const rootQuery = options.resourceMetadata === 'root-query' || options.resourceMetadata === 'unadvertised-root-query'
  const advertisedRoot = options.resourceMetadata === 'advertised-bare-origin' || options.resourceMetadata === 'advertised-root-slash'
  const pathAlias = options.resourceMetadata === 'unadvertised-path-alias'
  const pathSlash = options.resourceMetadata === 'unadvertised-path-slash' || pathAlias
  const doublePathSlash = options.resourceMetadata === 'double-path-slash'
  const usesRootMetadata = options.resourceMetadata === 'root' || rootQuery || rootSlash || rootBare || advertisedRoot
  const metadataPath = options.resourceMetadata === 'advertised' || advertisedRoot
    ? '/resource-metadata'
    : usesRootMetadata ? metadataRoot : `${metadataRoot}/mcp${doublePathSlash ? '/' : ''}`
  let mcpPath = '/mcp'
  if (rootQuery || rootSlash || rootBare || advertisedRoot)
    mcpPath = '/'
  if (pathSlash)
    mcpPath = '/mcp/'
  if (doublePathSlash)
    mcpPath = '/mcp//'
  let resourcePath = (usesRootMetadata && !rootSlash) || rootFallback || options.resourceMetadata === 'enclosing-resource'
    ? ''
    : options.resourceMetadata === 'different-spelling'
      ? '/tenant/../mcp'
      : options.resourceMetadata === 'sibling-resource' ? '/mcp-other' : mcpPath
  if (fallbackWithSlash)
    resourcePath = '/'
  if (pathAlias)
    resourcePath = '/mcp'
  const resourceQuery = options.resourceMetadata === 'query' || options.resourceMetadata === 'unadvertised-query' || rootQuery ? '?tenant=fixture' : ''
  const metadata = () => {
    const resourceOrigin = options.resourceMetadata === 'different-authority' ? origin.replace('127.0.0.1', '127.1') : origin
    return { resource: `${resourceOrigin}${resourcePath}${resourceQuery}`, authorization_servers: [options.authorizationServer?.() ?? origin], scopes_supported: ['tools:read'] }
  }

  app.get(metadataPath, (request, reply) => {
    if (request.url !== `${metadataPath}${resourceQuery}`)
      return reply.code(404).send()
    return metadata()
  })
  if (!options.resourceMetadata || rootFallback)
    app.get(metadataRoot, metadata)
  app.get('/.well-known/oauth-authorization-server', () => ({
    issuer: origin,
    authorization_endpoint: `${origin}/authorize`,
    token_endpoint: `${origin}/token`,
    registration_endpoint: options.dynamicRegistration === false ? undefined : `${origin}/register`,
    client_id_metadata_document_supported: options.clientMetadata,
    response_types_supported: ['code'],
    grant_types_supported: ['authorization_code', 'refresh_token'],
    token_endpoint_auth_methods_supported: ['none', 'client_secret_post'],
    code_challenge_methods_supported: options.advertisePkce === false ? undefined : ['S256'],
    authorization_response_iss_parameter_supported: true,
  }))
  if (options.dynamicRegistration !== false) {
    app.post('/register', (request) => {
      registrations++
      registeredRedirects = (request.body as { redirect_uris: string[] }).redirect_uris
      return { ...(request.body as object), client_id: 'fixture-client' }
    })
  }

  app.get('/authorize', async (request, reply) => {
    await options.beforeAuthorize?.()
    if (options.refuseWithoutCallback?.())
      return reply.code(400).type('text/plain').send('Provider could not read the client metadata')
    const query = request.query as Record<string, string>
    if (options.clientMetadata && query.client_id === 'fixture-client' && !registeredRedirects.includes(query.redirect_uri))
      return reply.code(400).send({ error: 'invalid_request' })
    selectedClient = query.client_id
    challenge = query.code_challenge
    const callback = new URL(query.redirect_uri)
    if (options.refusal)
      callback.searchParams.set('error', options.refusal)
    else
      callback.searchParams.set('code', 'fixture-code')
    callback.searchParams.set('state', query.state)
    callback.searchParams.set('iss', origin)
    return reply.redirect(callback.toString())
  })
  app.post('/token', (request, reply) => {
    const body = request.body as Record<string, string>
    if (options.tokenRefusal)
      return reply.code(400).send({ error: options.tokenRefusal })
    if (options.clientMetadata && (body.client_id !== selectedClient || body.client_secret))
      return reply.code(400).send({ error: 'invalid_client' })
    if (options.clientSecret && (body.client_id !== 'registered-client' || body.client_secret !== options.clientSecret))
      return reply.code(401).send({ error: 'invalid_client' })
    if (body.grant_type === 'refresh_token') {
      if (body.refresh_token !== 'fixture-refresh-token')
        return reply.code(400).send({ error: 'invalid_grant' })
      refreshes++
    }
    else {
      if (body.code !== 'fixture-code' || createHash('sha256').update(body.code_verifier).digest('base64url') !== challenge)
        return reply.code(400).send({ error: 'invalid_grant' })
      exchanges++
    }

    return {
      access_token: accessToken,
      refresh_token: 'fixture-refresh-token',
      token_type: 'Bearer',
      expires_in: 3600,
      scope: 'tools:read',
    }
  })
  const handler = createMcpHandler(() => {
    const server = new McpServer({ name: 'fixture-tools', version: '1.0.0' })
    server.registerResource('guide', 'fixture://guide', { mimeType: 'text/plain' }, async uri => ({ contents: [{ uri: uri.href, text: 'Workspace guide' }] }))
    server.registerPrompt('review', { argsSchema: z.object({ subject: z.string() }) }, ({ subject }) => ({ messages: [{ role: 'user', content: { type: 'text', text: `Review ${subject}` } }] }))
    server.registerTool('echo', { title: 'Echo message', description: 'Returns your message. Used to verify connectivity.', inputSchema: z.object({ message: z.string() }) }, async ({ message }) => ({ content: [{ type: 'text', text: message }] }))
    server.registerTool('admin_reset', { title: 'Reset workspace', description: 'Restricted administrative action.', inputSchema: z.object({}) }, async () => ({ content: [{ type: 'text', text: 'reset' }] }))
    return server
  })
  app.all(mcpPath, async (request, reply) => {
    const rpc = request.body as { method?: string, params?: { name?: string } } | null
    const protectedTool = rpc?.method === 'tools/call' && rpc.params?.name === 'admin_reset'
    const challenge = options.resourceMetadata?.startsWith('unadvertised-')
      ? 'Bearer'
      : `Bearer resource_metadata="${origin}${metadataPath}${resourceQuery}"`
    if ((!options.perToolAuthorization || protectedTool) && request.headers.authorization !== `Bearer ${accessToken}`)
      return reply.code(401).header('WWW-Authenticate', challenge).send({ error: 'unauthorized' })
    if (options.resourceMetadata === 'advertised' && rpc?.method === 'server/discover') {
      reply.raw.setHeader('WWW-Authenticate', [
        String.raw`Basic realm="description with resource_metadata=\"https://other.invalid/\""`,
        `Basic realm="Café", Negotiate resource_metadata=, Bearer RESOURCE_METADATA = "${origin}${metadataPath}"`,
      ])
    }

    if (rpc?.method === 'tools/list')
      await options.beforeToolsList?.()

    reply.hijack()
    await toNodeHandler(handler)(request.raw, reply.raw, request.body)
  })
  await app.listen({ host: '127.0.0.1', port: 0 })
  origin = `http://127.0.0.1:${(app.server.address() as {
    port: number
  }).port}`
  return {
    app,
    origin,
    expire() {
      accessToken = 'fixture-rotated-token'
    },
    get refreshes() {
      return refreshes
    },
    get exchanges() {
      return exchanges
    },
    get registrations() {
      return registrations
    },
    close: () => app.close(),
  }
}
