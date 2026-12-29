// Safe persistent Chromium profile packing, unpacking, and run-channel sync.
// Archives contain only persistent session state (cookies, storage, IndexedDB,
// preferences) and exclude caches, crashpads, lockfiles, and symlinks.

import { Buffer } from 'node:buffer'
import { createHash, randomUUID } from 'node:crypto'
import {
  chmod,
  lstat,
  mkdir,
  readdir,
  readFile,
  writeFile,
} from 'node:fs/promises'
import path from 'node:path'
import { gunzipSync, gzipSync } from 'node:zlib'
import { resolveChannelOrigin, resolveChannelToken } from './secret-bridge.mjs'

const ARCHIVE_MAGIC = Buffer.from('CAIRNBP1')
const MAX_FILES = 4096
const MAX_UNCOMPRESSED_BYTES = 192 * 1024 * 1024
const MAX_COMPRESSED_BYTES = 64 * 1024 * 1024
const TRANSFER_CHUNK_BYTES = 256 * 1024

const PROFILE_DIR_NAME = 'Default'

// Directory names anywhere in the Chromium profile that hold disposable caches,
// crash dumps, or runtime IPC state rather than session persistence.
const EXCLUDED_DIR_NAMES = new Set([
  'Cache',
  'Code Cache',
  'GPUCache',
  'GrShaderCache',
  'GraphiteDawnCache',
  'ShaderCache',
  'DawnGraphiteCache',
  'DawnWebGPUCache',
  'Crashpad',
  'BrowserMetrics',
  'component_crx_cache',
  'Safe Browsing',
  'blob_storage',
  'CacheStorage',
  'ScriptCache',
  'OnDeviceHeadSuggestModel',
  'OptimizationHints',
  'WidevineCdm',
  'MEIPreload',
  // Icons of the web apps Google Chrome preinstalls in every profile.
  'Manifest Resources',
  'CertificateRevocation',
  'FileTypePolicies',
  'OriginTrials',
  'PKIMetadata',
  'SSLErrorAssistant',
  'Subresource Filter',
  'TrustTokenKeyCommitments',
  'ZxcvbnData',
  'hyphen-data',
  'DeferredBrowserMetrics',
  'VideoDecodeStats',
])

const EXCLUDED_FILE_PREFIXES = [
  'Singleton',
  'DevToolsActivePort',
  '.org.chromium.Chromium',
  'BrowserMetrics',
]

const EXCLUDED_FILE_SUFFIXES = [
  '.lock',
  '.tmp',
  '-journal',
]

const EXCLUDED_EXACT_NAMES = new Set([
  'LOCK',
  'lockfile',
  'RunningChromeVersion',
  'Last Browser',
  'Last Version',
])

function isSafeProfilePath(relativePath) {
  return Boolean(relativePath) && !relativePath.startsWith('/') && !relativePath.includes('\0')
    && relativePath.split('/').every(segment => segment && segment !== '.' && segment !== '..')
}

export function isIncludedProfilePath(relativePath) {
  if (!isSafeProfilePath(relativePath))
    return false
  const segments = relativePath.split('/')
  // Beside the profile itself, Chrome's directories hold components it downloads.
  if (segments.length > 1 && segments[0] !== PROFILE_DIR_NAME)
    return false
  for (let i = 0; i < segments.length - 1; i++) {
    if (EXCLUDED_DIR_NAMES.has(segments[i]))
      return false
  }

  const base = segments[segments.length - 1]
  if (EXCLUDED_DIR_NAMES.has(base) || EXCLUDED_EXACT_NAMES.has(base))
    return false
  if (EXCLUDED_FILE_PREFIXES.some(prefix => base.startsWith(prefix)))
    return false
  if (EXCLUDED_FILE_SUFFIXES.some(suffix => base.endsWith(suffix)))
    return false
  return true
}

export async function packProfileDirectory(userDataDir) {
  const entries = []
  const chunks = []
  let totalBytes = 0

  async function walk(currentDir, prefix) {
    const dirents = await readdir(currentDir, { withFileTypes: true })
    dirents.sort((a, b) => a.name.localeCompare(b.name))
    for (const dirent of dirents) {
      const relative = prefix ? `${prefix}/${dirent.name}` : dirent.name
      const fullPath = path.join(currentDir, dirent.name)
      const info = await lstat(fullPath).catch(() => null)
      if (!info || info.isSymbolicLink())
        continue
      if (info.isDirectory()) {
        if (EXCLUDED_DIR_NAMES.has(dirent.name) || (!prefix && dirent.name !== PROFILE_DIR_NAME))
          continue
        await walk(fullPath, relative)
        continue
      }

      if (!info.isFile() || !isIncludedProfilePath(relative))
        continue
      if (entries.length >= MAX_FILES)
        throw new Error('Browser profile exceeds maximum file count.')
      const data = await readFile(fullPath)
      totalBytes += data.length
      if (totalBytes > MAX_UNCOMPRESSED_BYTES)
        throw new Error('Browser profile exceeds maximum uncompressed size.')
      entries.push({ path: relative, size: data.length })
      chunks.push(data)
    }
  }

  await walk(userDataDir, '')
  const header = Buffer.from(JSON.stringify({ version: 1, files: entries }), 'utf8')
  const headerLength = Buffer.alloc(4)
  headerLength.writeUInt32BE(header.length, 0)
  const raw = Buffer.concat([ARCHIVE_MAGIC, headerLength, header, ...chunks])
  const compressed = gzipSync(raw, { level: 6 })
  if (compressed.length > MAX_COMPRESSED_BYTES)
    throw new Error('Browser profile exceeds maximum compressed size.')
  return compressed
}

export async function unpackProfileArchive(compressed, userDataDir) {
  if (!compressed || compressed.length === 0)
    return 0
  if (compressed.length > MAX_COMPRESSED_BYTES)
    throw new Error('Browser profile archive exceeds size limit.')
  const raw = gunzipSync(compressed, { maxOutputLength: MAX_UNCOMPRESSED_BYTES + 4 * 1024 * 1024 })
  if (raw.length < 12 || !raw.subarray(0, 8).equals(ARCHIVE_MAGIC))
    throw new Error('Invalid browser profile archive header.')
  const headerLength = raw.readUInt32BE(8)
  if (headerLength === 0 || 12 + headerLength > raw.length)
    throw new Error('Invalid browser profile metadata length.')
  const metadata = JSON.parse(raw.subarray(12, 12 + headerLength).toString('utf8'))
  if (metadata?.version !== 1 || !Array.isArray(metadata.files) || metadata.files.length > MAX_FILES)
    throw new Error('Unsupported browser profile archive format.')

  const rootResolved = path.resolve(userDataDir)
  await mkdir(rootResolved, { recursive: true, mode: 0o700 })
  await chmod(rootResolved, 0o700)

  let offset = 12 + headerLength
  let restored = 0
  for (const entry of metadata.files) {
    if (typeof entry?.path !== 'string' || !Number.isInteger(entry?.size) || entry.size < 0)
      throw new Error('Corrupt browser profile entry.')
    if (!isSafeProfilePath(entry.path))
      throw new Error(`Unsafe browser profile path: ${entry.path}`)
    if (offset + entry.size > raw.length)
      throw new Error('Truncated browser profile archive.')
    // An archive saved before a path was excluded still opens, without that file.
    if (!isIncludedProfilePath(entry.path)) {
      offset += entry.size
      continue
    }

    const destination = path.resolve(rootResolved, entry.path)
    if (destination !== rootResolved && !destination.startsWith(`${rootResolved}${path.sep}`))
      throw new Error('Browser profile path escapes target directory.')

    await mkdir(path.dirname(destination), { recursive: true, mode: 0o700 })
    await writeFile(destination, raw.subarray(offset, offset + entry.size), { mode: 0o600 })
    offset += entry.size
    restored += 1
  }

  if (offset !== raw.length)
    throw new Error('Unexpected trailing data in browser profile archive.')
  return restored
}

// Wait briefly after context.close() for Chromium and its NetworkService utility process
// to remove SingletonLock and commit SQLite cookie/storage journals before packing.
export async function waitForProfileFlush(userDataDir, timeoutMs = 1500) {
  if (!userDataDir)
    return
  const watched = [
    path.join(userDataDir, 'SingletonLock'),
    path.join(userDataDir, 'Default', 'Cookies-journal'),
    path.join(userDataDir, 'Default', 'Cookies-wal'),
    path.join(userDataDir, 'Default', 'Network', 'Cookies-journal'),
    path.join(userDataDir, 'Default', 'Network', 'Cookies-wal'),
  ]
  const deadline = Date.now() + timeoutMs
  while (Date.now() < deadline) {
    let busy = false
    for (const candidate of watched) {
      try {
        await lstat(candidate)
        busy = true
        break
      }
      catch {
        // File absent -> flushed.
      }
    }

    if (!busy)
      return
    await new Promise(resolve => setTimeout(resolve, 25))
  }
}

async function channelRequest({
  body,
  origin,
  token,
  fetchImpl,
}) {
  const response = await fetchImpl(`${origin}/browser-profile`, {
    method: 'POST',
    headers: {
      'authorization': `Bearer ${token}`,
      'content-type': 'application/json',
    },
    body: JSON.stringify(body),
    redirect: 'error',
    signal: AbortSignal.timeout(60000),
  })
  let payload = null
  let unreadable = null
  try {
    payload = await response.json()
  }
  catch (error) {
    unreadable = error
  }

  if (!response.ok) {
    const error = new Error(payload?.error || `Browser profile sync failed (HTTP ${response.status}).`)
    error.httpStatus = response.status
    throw error
  }

  // A success whose body was lost or truncated is an unknown outcome, like a reset.
  if (unreadable || !payload || typeof payload !== 'object')
    throw new Error('Browser profile sync response was lost.')
  return payload
}

// The server may have applied a request that produced no readable response: a timeout,
// a reset, a truncated body, or a relay that lost the connection (502-504).
function isTransportFailure(error) {
  return error?.httpStatus === undefined || [502, 503, 504].includes(error.httpStatus)
}

export async function pullProfile({
  origin = resolveChannelOrigin(),
  token = resolveChannelToken(),
  fetchImpl = globalThis.fetch,
} = {}) {
  // One key per acquisition: if the response to pull_start is lost (timeout, reset),
  // the retry with the same key takes back the lease the server already reserved.
  const acquisitionKey = randomUUID()
  const startRequest = () => channelRequest({
    body: { action: 'pull_start', acquisitionKey },
    origin,
    token,
    fetchImpl,
  })
  let start
  try {
    start = await startRequest()
  }
  catch (error) {
    if (!isTransportFailure(error))
      throw error
    start = await startRequest()
  }

  const leaseId = typeof start?.leaseId === 'string' && start.leaseId.trim() ? start.leaseId : null
  if (!leaseId)
    throw new Error('Malformed browser profile response: missing leaseId.')
  const revision = start?.revision || null
  const totalBytes = Number(start?.totalBytes || 0)
  if (!Number.isFinite(totalBytes) || totalBytes < 0)
    throw new Error('Malformed browser profile response: invalid totalBytes.')
  if (totalBytes === 0) {
    return { leaseId, revision, archive: null }
  }

  try {
    let archive
    if (typeof start?.data === 'string' && start.data.length > 0 && start.nextOffset == null) {
      archive = Buffer.from(start.data, 'base64')
    }
    else {
      const chunks = []
      let offset = 0
      if (typeof start?.data === 'string' && start.data.length > 0) {
        const first = Buffer.from(start.data, 'base64')
        chunks.push(first)
        offset = first.length
      }

      while (offset < totalBytes) {
        const part = await channelRequest({
          body: { action: 'pull_chunk', leaseId, offset },
          origin,
          token,
          fetchImpl,
        })
        const bytes = Buffer.from(part?.data || '', 'base64')
        if (bytes.length === 0)
          throw new Error('Truncated browser profile download.')
        chunks.push(bytes)
        offset += bytes.length
        if (part?.nextOffset == null)
          break
      }

      archive = Buffer.concat(chunks)
    }

    if (archive.length !== totalBytes)
      throw new Error('Browser profile download size mismatch.')
    if (start?.sha256 && createHash('sha256').update(archive).digest('hex') !== start.sha256)
      throw new Error('Browser profile download checksum mismatch.')
    return { leaseId, revision, archive }
  }
  catch (error) {
    // Release the exclusive lease if chunked download or digest verification fails.
    await releaseProfileLease({
      leaseId,
      origin,
      token,
      fetchImpl,
    })
    throw error
  }
}

export async function pushProfile({
  leaseId,
  archive,
  release = false,
  origin = resolveChannelOrigin(),
  token = resolveChannelToken(),
  fetchImpl = globalThis.fetch,
}) {
  const sha256 = createHash('sha256').update(archive).digest('hex')
  const committed = (payload) => {
    if (typeof payload?.revision !== 'string' || !payload.revision)
      throw new Error('Browser profile save was not confirmed.')
    return payload
  }

  if (archive.length <= TRANSFER_CHUNK_BYTES) {
    return committed(await channelRequest({
      body: {
        action: 'push_commit',
        leaseId,
        release,
        totalBytes: archive.length,
        sha256,
        data: archive.toString('base64'),
      },
      origin,
      token,
      fetchImpl,
    }))
  }

  const started = await channelRequest({
    body: {
      action: 'push_start',
      leaseId,
      totalBytes: archive.length,
      sha256,
    },
    origin,
    token,
    fetchImpl,
  })
  const uploadId = started?.uploadId
  if (!uploadId)
    throw new Error('Missing browser profile upload handle.')
  for (let offset = 0; offset < archive.length; offset += TRANSFER_CHUNK_BYTES) {
    const slice = archive.subarray(offset, Math.min(offset + TRANSFER_CHUNK_BYTES, archive.length))
    await channelRequest({
      body: {
        action: 'push_chunk',
        leaseId,
        uploadId,
        offset,
        data: slice.toString('base64'),
      },
      origin,
      token,
      fetchImpl,
    })
  }

  return committed(await channelRequest({
    body: {
      action: 'push_commit',
      leaseId,
      uploadId,
      release,
    },
    origin,
    token,
    fetchImpl,
  }))
}

export async function heartbeatProfileLease({
  leaseId,
  origin = resolveChannelOrigin(),
  token = resolveChannelToken(),
  fetchImpl = globalThis.fetch,
}) {
  if (!leaseId)
    throw new Error('Missing browser profile lease handle.')
  return channelRequest({
    body: { action: 'heartbeat', leaseId },
    origin,
    token,
    fetchImpl,
  })
}

export async function releaseProfileLease({
  leaseId,
  origin = resolveChannelOrigin(),
  token = resolveChannelToken(),
  fetchImpl = globalThis.fetch,
}) {
  if (!leaseId)
    return
  await channelRequest({
    body: { action: 'release', leaseId },
    origin,
    token,
    fetchImpl,
  }).catch(() => {})
}

export { removeDirectory as wipeProfileDirectory } from './files.mjs'

// Only the private channel receives this response. Never propagate provider
// messages, response bodies or transport errors to the tool.
export async function readApprovedSecret({
  leaseId,
  requestId,
  pageOrigin,
  selector,
  origin = resolveChannelOrigin(),
  token = resolveChannelToken(),
  fetchImpl = globalThis.fetch,
}) {
  const payload = await channelRequest({
    body: { action: 'fill', leaseId, target: { requestId, origin: pageOrigin, selector } },
    origin,
    token,
    fetchImpl,
  }).catch(() => null)
  if (payload?.output !== 'secret' || typeof payload.value !== 'string' || payload.value.length < 3)
    throw new Error('Private fill unavailable. Check the request status and destination. Never ask for the value in chat.')

  return payload.value
}
