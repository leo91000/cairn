import { readFileSync } from 'node:fs'
import { createServer } from 'node:http'
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  it,
} from 'vitest'
import { parse, stringify } from 'yaml'
import { deploy } from '../release/deploy-coolify.mjs'

describe('coolify deployment over HTTP', () => {
  let server
  let config
  let requests
  let patchStatus
  let healthResponses
  let compose
  let releaseImage
  let environment
  let bulkFailures
  let environmentResponse

  beforeEach(async () => {
    requests = []
    patchStatus = 201
    compose = readFileSync(new URL('../../deploy/beacon/compose.production.yaml', import.meta.url), 'utf8')
    releaseImage = undefined
    bulkFailures = []
    environmentResponse = undefined
    environment = [
      { key: 'CAIRN_BEACON_IMAGE', value: `ghcr.io/owner/cairn-beacon@sha256:${'c'.repeat(64)}`, is_literal: true },
      { key: 'CAIRN_INSTALLATION_IMAGE', value: `ghcr.io/owner/cairn@sha256:${'d'.repeat(64)}`, is_literal: true },
    ]
    healthResponses = [{ status: 'ok', commit: 'new-commit' }]
    server = createServer(async (request, response) => {
      let body = ''
      for await (const chunk of request)
        body += chunk
      requests.push({
        method: request.method,
        path: request.url,
        authorization: request.headers.authorization,
        body: body ? JSON.parse(body) : undefined,
      })
      response.setHeader('content-type', 'application/json')
      if (request.url === '/api/v1/services/cairn-service') {
        response.end(JSON.stringify({ docker_compose_raw: compose }))
        return
      }

      if (request.url === '/api/v1/services/cairn-service/envs' && request.method === 'GET') {
        response.end(environmentResponse ?? JSON.stringify(environment))
        return
      }

      if (request.url === '/api/v1/services/cairn-service/envs/bulk') {
        const failure = bulkFailures.shift()
        const data = JSON.parse(body).data
        if (failure === 'partial') {
          Object.assign(environment[0], data[0])
        }
        else if (patchStatus < 300 && failure !== 'reject') {
          for (const item of data) {
            const current = environment.find(env => env.key === item.key)
            Object.assign(current, item)
          }
        }

        response.statusCode = failure === 'partial' || failure === 'reject' ? 500 : patchStatus
        response.end('{}')
        return
      }

      if (request.url === '/health') {
        const health = healthResponses.length > 1 ? healthResponses.shift() : healthResponses[0]
        response.statusCode = health ? 200 : 503
        response.end(JSON.stringify(health))
        return
      }

      if (request.url === '/install/release') {
        response.end(JSON.stringify({ image: releaseImage ?? config.installationImage }))
        return
      }

      response.statusCode = request.method === 'PATCH' ? patchStatus : 200
      response.end('{}')
    })
    await new Promise(resolve => server.listen(0, '127.0.0.1', resolve))
    const origin = `http://127.0.0.1:${server.address().port}`
    config = {
      coolifyUrl: origin,
      publicUrl: origin,
      serviceUuid: 'cairn-service',
      token: 'test-token',
      image: `ghcr.io/owner/cairn@sha256:${'a'.repeat(64)}`,
      installationImage: `ghcr.io/leo91000/cairn@sha256:${'b'.repeat(64)}`,
      commit: 'new-commit',
    }
  })

  afterEach(async () => {
    server.closeAllConnections()
    await new Promise(resolve => server.close(resolve))
  })

  it('deploys the beacon image and approves the paired installation without touching a runner', async () => {
    healthResponses = [{ status: 'ok', commit: 'old-commit' }, null, { status: 'ok', commit: config.commit }]
    await deploy(config, { intervalMs: 0, timeoutMs: 1000 })
    expect(requests.filter(request => request.method !== 'GET').map(request => [request.method, request.path, request.body])).toEqual([
      ['PATCH', '/api/v1/services/cairn-service/envs/bulk', {
        data: [
          { key: 'CAIRN_BEACON_IMAGE', value: config.image, is_literal: true },
          { key: 'CAIRN_INSTALLATION_IMAGE', value: config.installationImage, is_literal: true },
        ],
      }],
      ['POST', '/api/v1/services/cairn-service/restart', undefined],
    ])
    expect(environment.map(env => env.value)).toEqual([config.image, config.installationImage])
    expect(requests.some(request => request.path === '/install/release')).toBe(true)
    const healthRequests = requests.filter(request => request.path === '/health')
    expect(healthRequests).toHaveLength(3)
    expect(healthRequests.every(request => !request.authorization)).toBe(true)
  })

  it('repairs a half-applied bulk update before restarting', async () => {
    bulkFailures = ['partial']
    await deploy(config, { intervalMs: 0, timeoutMs: 1000 })
    expect(environment.map(env => env.value)).toEqual([config.image, config.installationImage])
    const mutations = requests.filter(request => request.method !== 'GET')
    expect(mutations.map(request => request.path)).toEqual([
      '/api/v1/services/cairn-service/envs/bulk',
      '/api/v1/services/cairn-service/envs/bulk',
      '/api/v1/services/cairn-service/restart',
    ])
  })

  it('refuses masked previous values before any mutation', async () => {
    environment[0].value = '********'
    await expect(deploy(config)).rejects.toThrow('read:sensitive')
    expect(requests.every(request => request.method === 'GET')).toBe(true)
  })

  it('restores the previous pair if a half-applied update cannot be repaired', async () => {
    const previous = structuredClone(environment)
    bulkFailures = ['partial', 'reject']
    await expect(deploy(config)).rejects.toThrow('Previous image pair restored')
    expect(environment).toEqual(previous)
    expect(requests.some(request => request.path.endsWith('/restart'))).toBe(false)
  })

  it('reports that restarts must stay frozen when repair and restoration both fail', async () => {
    bulkFailures = ['partial', 'reject', 'reject']
    await expect(deploy(config)).rejects.toThrow('freeze restarts and repair both values manually')
    expect(requests.some(request => request.path.endsWith('/restart'))).toBe(false)
  })

  it('never includes a malformed environment response in an error', async () => {
    environmentResponse = 'fixture-sensitive-env'
    await expect(deploy(config)).rejects.toMatchObject({ message: 'Coolify GET /api/v1/services/cairn-service/envs returned invalid JSON' })
    expect(requests.every(request => request.method === 'GET')).toBe(true)
  })

  it('never includes malformed Compose contents in an error', async () => {
    compose = 'services: [fixture-sensitive-compose'
    await expect(deploy(config)).rejects.toMatchObject({ message: 'Coolify returned invalid beacon production Compose' })
    expect(requests.every(request => request.method === 'GET')).toBe(true)
  })

  it.each(['two-replicas', 'start-first'])('refuses unsafe beacon target %s before any mutation', async (target) => {
    const document = parse(readFileSync(new URL('../../deploy/beacon/compose.production.yaml', import.meta.url), 'utf8'))
    if (target === 'two-replicas')
      document.services.beacon.deploy.replicas = 2
    else
      document.services.beacon.deploy.update_config.order = 'start-first'
    compose = stringify(document)

    await expect(deploy(config, { intervalMs: 0, timeoutMs: 1000 })).rejects.toThrow('single-process Beacon')
    expect(requests.every(request => request.method === 'GET')).toBe(true)
  })

  it('fails when beacon health is current but installation approval is stale', async () => {
    releaseImage = `ghcr.io/leo91000/cairn@sha256:${'c'.repeat(64)}`
    await expect(deploy(config, { intervalMs: 0, timeoutMs: 25 })).rejects.toThrow('installation image')
  })

  it('fails on a Beacon environment update without restarting or leaking API bodies', async () => {
    patchStatus = 401
    await expect(deploy(config)).rejects.toThrow('HTTP 401')
    expect(requests.some(request => request.method === 'POST')).toBe(false)
  })


})

it('routes the optional wildcard overlay to Beacon with a DNS-01 certificate resolver', () => {
  const overlay = parse(readFileSync(new URL('../../deploy/beacon/compose.subdomains.yaml', import.meta.url), 'utf8'))
  expect(Object.keys(overlay.services)).toEqual(['beacon'])
  const { environment, labels } = overlay.services.beacon
  expect(environment.CAIRN_BEACON_INSTALLATION_SUBDOMAINS).toBe('true')
  expect(labels['traefik.http.routers.cairn-beacon.tls.certresolver']).toContain('CAIRN_PROXY_WILDCARD_CERT_RESOLVER:?')
  expect(labels['traefik.http.routers.cairn-beacon.tls.domains[0].main']).toBe('cairn.build')
  expect(labels['traefik.http.routers.cairn-beacon.tls.domains[0].sans']).toBe('*.cairn.build')
  const expression = labels['traefik.http.routers.cairn-beacon.rule'].match(/HostRegexp\(`(.+)`\)/)[1]
  const hostname = new RegExp(expression)
  expect(hostname.test('quiet-cedar-1234abcd.cairn.build')).toBe(true)
  for (const host of ['cairn.build.evil.test', 'a.b.cairn.build', 'quiet-cedar.cairnXbuild'])
    expect(hostname.test(host)).toBe(false)
})
