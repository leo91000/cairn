import { Buffer } from 'node:buffer'
import { engines } from './cli-updates.mjs'
import { servedTools } from './served-tools.mjs'

const production = 'https://cairn.build/install/release'
const registry = 'https://registry.npmjs.org'
const limit = 4 * 1024 * 1024
const versionPattern = /^(?:0|[1-9]\d{0,8})\.(?:0|[1-9]\d{0,8})\.(?:0|[1-9]\d{0,8})$/

class SourceError extends Error {}

function version(value) {
  if (typeof value !== 'string' || !versionPattern.test(value))
    throw new SourceError('invalid release version')
  return value
}

// Even a valid image can redirect its config blob. Permit a single jump to
// GitHub's CDN without forwarding the anonymous registry pull credential.
async function download(fetch, url, headers, signal) {
  const options = { signal, redirect: 'manual' }
  let response = await fetch(url, { ...options, headers })
  if (response.status === 307 && url.startsWith('https://ghcr.io/') && url.includes('/blobs/')) {
    await response.body?.cancel()
    const target = new URL(response.headers.get('location'))
    if (target.protocol !== 'https:' || target.origin !== 'https://pkg-containers.githubusercontent.com' || target.username || target.password)
      throw new SourceError('unexpected registry redirect')
    response = await fetch(target.href, options)
  }

  if (response.status !== 200 || !response.body) {
    await response.body?.cancel()
    throw new SourceError(`HTTP ${response.status}`)
  }

  const chunks = []
  let bytes = 0
  for await (const chunk of response.body) {
    bytes += chunk.length
    if (bytes > limit)
      throw new SourceError('response exceeds 4 MiB')
    chunks.push(chunk)
  }

  return new Response(Buffer.concat(chunks, bytes))
}

async function served(read) {
  // servedTools checks the image and config digests. Restrict its dynamic
  // requests to this repository, including untrusted nested manifest digests.
  const tools = await servedTools(production, {
    fetch: (url, { headers }) => {
      const target = String(url)
      if (target !== production
        && target !== 'https://ghcr.io/token?scope=repository:leo91000/cairn:pull'
        && !/^https:\/\/ghcr\.io\/v2\/leo91000\/cairn\/(?:manifests|blobs)\/sha256:[a-f0-9]{64}$/.test(target)) {
        throw new SourceError('unexpected image reference')
      }

      return read(target, headers)
    },
  })
  return Object.fromEntries(Object.keys(engines).map(id => [id, version(tools[id])]))
}

function npmSource(pkg, channel) {
  const label = `${pkg}@${channel}`
  const url = `${registry}/${pkg}/${channel}`
  return {
    label,
    url,
    async load(read) {
      const release = await (await read(url)).json()
      if (release?.name !== pkg)
        throw new SourceError('unexpected npm package')
      if (release.deprecated)
        throw new SourceError('deprecated npm release')
      const resolved = version(release.version)
      if (versionPattern.test(channel) && resolved !== channel)
        throw new SourceError('pin mismatch')
      return resolved
    },
  }
}

async function manifest(read) {
  const engine = engines.antigravity
  const release = await (await read(engine.manifest)).json()
  const current = version(release?.version)
  const prefix = `https://storage.googleapis.com/antigravity-public/antigravity-cli/${current}-`
  const suffix = `/${engine.archive}`
  const url = release.url
  if (typeof url !== 'string' || !url.startsWith(prefix) || !url.endsWith(suffix)
    || !/^\d+$/.test(url.slice(prefix.length, -suffix.length))
    || typeof release.sha512 !== 'string' || !/^[0-9a-f]{128}$/.test(release.sha512)) {
    throw new SourceError('invalid archive metadata')
  }

  return current
}

const github = {
  codex: { repo: 'openai/codex', prefix: 'rust-v' },
  opencode: { repo: 'anomalyco/opencode', prefix: 'v' },
}

async function notes(id, read) {
  if (github[id]) {
    const { repo, prefix } = github[id]
    const release = await (await read(`https://api.github.com/repos/${repo}/releases/latest`)).json()
    const tag = release?.tag_name
    if (release?.draft !== false || release.prerelease !== false || typeof tag !== 'string' || !tag.startsWith(prefix) || typeof release.body !== 'string')
      throw new SourceError('unexpected GitHub release')
    return [{
      version: version(tag.slice(prefix.length)),
      link: `https://github.com/${repo}/releases/tag/${tag}`,
      body: release.body,
    }]
  }

  const google = id === 'antigravity'
  const url = google
    ? 'https://antigravity.google/docs/changelog.md'
    : 'https://raw.githubusercontent.com/anthropics/claude-code/main/CHANGELOG.md'
  const markdown = (await (await read(url)).text()).replaceAll('\r\n', '\n')
  // Google publishes several products together, some with identical versions.
  const section = google ? markdown.split(/^## Antigravity CLI *$/m, 2)[1]?.split(/^## /m, 1)[0] : markdown
  const heading = google ? /^### \[v([\d.]+)\].*$/gm : /^## ([\d.]+) *$/gm
  const count = google ? 1 : 32
  const parts = section?.split(heading, 1 + 2 * count) ?? []
  if (parts.length < 3)
    throw new SourceError('missing changelog headings')

  const releases = []
  for (let i = 1; i < parts.length; i += 2) {
    const v = version(parts[i])
    releases.push({
      version: v,
      link: google
        ? 'https://antigravity.google/docs/changelog/?tab=cli'
        : `https://github.com/anthropics/claude-code/blob/main/CHANGELOG.md#${v.replaceAll('.', '')}`,
      body: parts[i + 1],
    })
  }

  return releases
}

export async function collect({ fetch = globalThis.fetch, timeout = 15000 } = {}) {
  const errors = []

  async function observe(label, load) {
    // Preserve closed diagnostics even when servedTools wraps a fetch error.
    let failure

    async function read(url, headers) {
      const signal = AbortSignal.timeout(timeout)
      try {
        return await download(fetch, url, headers, signal)
      }
      catch (error) {
        failure = signal.aborted ? 'deadline exceeded' : error instanceof SourceError ? error.message : 'network failure'
        throw error
      }
    }

    try {
      return await load(read)
    }
    catch (error) {
      const reason = error instanceof SourceError ? error.message : 'invalid source data'
      errors.push(`${label} — ${failure ?? reason}`)
    }
  }

  const productionVersions = observe('Served image', served)
  const rows = await Promise.all(Object.entries(engines).map(async ([id, engine]) => {
    const selected = id === 'antigravity'
      ? { label: 'Google linux_amd64', url: engine.manifest, load: manifest }
      : npmSource(engine.package, engine.channel)
    const sources = new Map([[selected.label, selected]])
    if (engine.package) {
      if (id === 'claude') {
        const stable = npmSource(engine.package, 'stable')
        sources.set(stable.label, stable)
      }

      const packages = id === 'opencode' ? ['@opencode/cli', 'opencode-ai'] : [engine.package]
      for (const pkg of packages) {
        const source = npmSource(pkg, 'latest')
        sources.set(source.label, source)
      }
    }

    const [releases, channels] = await Promise.all([
      observe(`${engine.name} notes`, read => notes(id, read)),
      Promise.all([...sources.values()].map(async ({ label, url, load }) => ({ label, url, version: await observe(label, load) }))),
    ])
    return {
      id,
      engine,
      channels,
      releases: releases ?? [],
      served: (await productionVersions)?.[id],
    }
  }))
  return { rows, errors: errors.sort(), production }
}
