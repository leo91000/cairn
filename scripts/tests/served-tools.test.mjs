import { spawnSync } from 'node:child_process'
import { createHash } from 'node:crypto'
import {
  mkdtempSync,
  readFileSync,
  rmSync,
  writeFileSync,
} from 'node:fs'
import os from 'node:os'
import path from 'node:path'
import process from 'node:process'
import { describe, expect, it } from 'vitest'
import {
  qualifiedTargets,
  rollbackTarget,
  rollbackTargets,
  servedTools,
  verifyServed,
} from '../release/served-tools.mjs'

const digestOf = body => `sha256:${createHash('sha256').update(body).digest('hex')}`

// Production and a content-addressed registry serving one multi-platform image.
function registry({
  env,
  release,
  tamper = false,
  platforms = ['amd64'],
}) {
  const config = JSON.stringify({ config: { Env: env } })
  const manifest = JSON.stringify({ mediaType: 'application/vnd.oci.image.manifest.v1+json', config: { digest: digestOf(config) } })
  const index = JSON.stringify({
    mediaType: 'application/vnd.oci.image.index.v1+json',
    manifests: platforms.map(architecture => ({ digest: digestOf(manifest), platform: { os: 'linux', architecture } })),
  })
  const image = `ghcr.io/leo91000/cairn@${digestOf(index)}`
  const responses = {
    'https://cairn.example/install/release': JSON.stringify(release ?? { image }),
    'https://ghcr.io/token?scope=repository:leo91000/cairn:pull': JSON.stringify({ token: 'anonymous' }),
    [`https://ghcr.io/v2/leo91000/cairn/manifests/${digestOf(index)}`]: index,
    [`https://ghcr.io/v2/leo91000/cairn/manifests/${digestOf(manifest)}`]: manifest,
    [`https://ghcr.io/v2/leo91000/cairn/blobs/${digestOf(config)}`]: tamper ? config.replace('APP_', 'XAPP_') : config,
  }
  return async (url) => {
    const body = responses[String(url)]
    return body === undefined ? new Response('missing', { status: 404 }) : new Response(body)
  }
}

describe('served release tools', () => {
  it('reads the tool versions recorded in the installation image production serves', async () => {
    const fetch = registry({ env: ['PATH=/usr/bin', 'APP_CODEX_VERSION=0.164.0', 'APP_GH_VERSION=2.103.2', 'APP_CLAUDE_VERSION=2.1.308', 'APP_OPENCODE_VERSION=1.19.4', 'APP_ANTIGRAVITY_VERSION=1.5.14', 'APP_PATCHRIGHT_VERSION=1.66.1', 'APP_CHROME_VERSION=159.0.8154.112', 'APP_COMMIT=abc'] })
    expect(await servedTools('https://cairn.example', { fetch })).toEqual({
      codex: '0.164.0',
      gh: '2.103.2',
      claude: '2.1.308',
      opencode: '1.19.4',
      antigravity: '1.5.14',
      patchright: '1.66.1',
      chrome: '159.0.8154.112',
    })
  })

  it('refuses a mutable image, registry content that misses its digest, or no linux/amd64 image', async () => {
    const env = ['APP_OPENCODE_VERSION=1.19.4']
    await expect(servedTools('https://cairn.example', { fetch: registry({ env, release: { image: 'ghcr.io/leo91000/cairn:latest' } }) }))
      .rejects
      .toThrow('Production does not report an immutable installation image')
    await expect(servedTools('https://cairn.example', { fetch: registry({ env, tamper: true }) })).rejects.toThrow('Registry content does not match')
    await expect(servedTools('https://cairn.example', { fetch: registry({ env, platforms: ['arm64'] }) })).rejects.toThrow('no linux/amd64 manifest')
  })

  it('names the source when production is unavailable', async () => {
    const fetch = async () => new Response('unavailable', { status: 503 })
    await expect(servedTools('https://cairn.example', { fetch })).rejects.toThrow('Request to https://cairn.example/install/release failed: HTTP 503')
  })
})

describe('rollback targets', () => {
  it('uses the engine releases the served image records, and never guesses one', () => {
    const served = { codex: '0.164.0', claude: '2.1.308', opencode: '1.19.4' }
    expect(rollbackTargets({ ...served, gh: '2.103.2' })).toEqual(served)
    expect(qualifiedTargets({
      SERVED_FOUND: 'true',
      SERVED_CODEX: served.codex,
      SERVED_CLAUDE: served.claude,
      SERVED_OPENCODE: served.opencode,
    })).toEqual(served)
    expect(qualifiedTargets({ SERVED_FOUND: 'false' })).toBeNull()
    for (const codex of [undefined, '', 'latest'])
      expect(() => rollbackTargets({ ...served, codex })).toThrow('The served image does not record its Codex release')
    expect(() => rollbackTargets({ codex: '0.164.0', claude: '2.1.308' })).toThrow('The served image does not record its OpenCode release')
  })

  it('qualifies the served release only when it is known, supported and different', () => {
    expect(rollbackTarget('codex', '0.164.0', '0.163.0')).toEqual({ target: '0.164.0', reason: '' })
    expect(rollbackTarget('codex', '0.164.0', '0.164.0')).toEqual({ target: null, reason: '' })
    expect(rollbackTarget('claude', '2.1.280', '2.1.308')).toEqual({ target: '2.1.280', reason: '' })
    expect(rollbackTarget('opencode', '2.6.4', '2.6.4')).toEqual({ target: null, reason: '' })
    // No version is guessed when production or its image could not be read.
    expect(rollbackTarget('claude', '', '2.1.308')).toMatchObject({ target: null, reason: expect.stringContaining('unknown') })
    // A rollback runs the served image's own adapter.
    expect(rollbackTarget('opencode', '1.19.6', '2.6.4')).toMatchObject({ target: null, reason: expect.stringContaining('older than this adapter\'s minimum 2.6.4') })
  })
})

describe('deploy verification', () => {
  const served = registry({ env: ['APP_CODEX_VERSION=0.164.0', 'APP_CLAUDE_VERSION=2.1.308', 'APP_OPENCODE_VERSION=1.19.4'] })
  const current = { codex: '0.164.0', claude: '2.1.308', opencode: '1.19.4' }
  const candidate = { codex: '0.165.0', claude: '2.1.315', opencode: '1.19.5' }
  const verify = (qualified, resolved) => verifyServed({ qualified, resolved, publicUrl: 'https://cairn.example' }, { fetch: served })

  it('accepts the release the rollback checks used, or this release\'s own engines on a retry', async () => {
    expect(await verify(current, candidate)).toEqual(current)
    expect(await verify(candidate, current)).toEqual(current)
  })

  it('refuses production drift, partial matches and unknown rollback targets', async () => {
    await expect(verify({ ...current, claude: '2.1.280' }, candidate)).rejects.toThrow('Production now serves')
    await expect(verify({ ...current, codex: '0.163.0' }, { ...candidate, codex: current.codex })).rejects.toThrow('Production now serves')
    await expect(verify({ claude: current.claude, opencode: current.opencode }, current)).rejects.toThrow('could not read the served release')
    await expect(verify(null, current)).rejects.toThrow('could not read the served release')
  })
})

describe('served-tools command', () => {
  it('records all three rollback targets on schema 3, or null when production is unknown', () => {
    const directory = mkdtempSync(path.join(os.tmpdir(), 'cairn-evidence-'))
    try {
      const record = path.resolve('scripts/ci/record-release-evidence.mjs')
      const served = { codex: '0.164.0', claude: '2.1.308', opencode: '1.19.4' }
      for (const found of ['true', 'false']) {
        const result = spawnSync(process.execPath, [record], {
          cwd: directory,
          encoding: 'utf8',
          env: {
            GITHUB_REPOSITORY: 'leo91000/cairn',
            SERVED_FOUND: found,
            SERVED_CODEX: served.codex,
            SERVED_CLAUDE: served.claude,
            SERVED_OPENCODE: served.opencode,
            CODEX_VERSION: '0.165.0',
          },
        })
        expect(result.status, result.stderr).toBe(0)
        expect(JSON.parse(readFileSync(path.join(directory, 'release-evidence/image.json'), 'utf8'))).toMatchObject({
          schema: 3,
          served: found === 'true' ? served : null,
          tools: { codex: '0.165.0' },
        })
      }
    }
    finally {
      rmSync(directory, { recursive: true, force: true })
    }
  })

  it('warns on pull requests and main, but fails a release, when the served release is unknown', () => {
    const directory = mkdtempSync(path.join(os.tmpdir(), 'cairn-served-tools-'))
    try {
      const output = path.join(directory, 'outputs')
      for (const [refType, status] of [['branch', 0], ['tag', 1]]) {
        writeFileSync(output, '')
        const { CAIRN_BEACON_ORIGIN: _, ...env } = process.env
        const result = spawnSync(process.execPath, ['scripts/release/served-tools.mjs'], { encoding: 'utf8', env: { ...env, GITHUB_OUTPUT: output, GITHUB_REF_TYPE: refType }, timeout: 10000 })
        expect(result.status).toBe(status)
        expect(readFileSync(output, 'utf8')).toBe('found=false\nclaude=\nopencode=\ncodex=\n')
      }
    }
    finally {
      rmSync(directory, { recursive: true, force: true })
    }
  })
})
