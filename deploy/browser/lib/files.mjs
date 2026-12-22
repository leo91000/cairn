// File transfer helpers for cairn_browser downloads and uploads.
// Downloads land in an agent-readable directory outside the persistent profile;
// uploads read local files the agent names. Both are bounded in count and size.

import { randomUUID } from 'node:crypto'
import {
  chmod,
  lstat,
  mkdir,
  open,
  realpath,
  rm,
} from 'node:fs/promises'
import os from 'node:os'
import path from 'node:path'
import process from 'node:process'

export const MAX_DOWNLOAD_BYTES = 256 * 1024 * 1024
export const MAX_DOWNLOAD_DURATION_MS = 10 * 60 * 1000
export const MAX_UPLOAD_FILES = 20
export const MAX_UPLOAD_FILE_BYTES = 100 * 1024 * 1024
export const MAX_UPLOAD_TOTAL_BYTES = 250 * 1024 * 1024
const MAX_FILE_NAME_LENGTH = 180

export function resolveDownloadDirectory(env = process.env) {
  const configured = env.CAIRN_BROWSER_DOWNLOAD_DIR
  return path.resolve(configured || path.join(os.tmpdir(), 'cairn-browser-downloads'))
}

export async function ensurePrivateDirectory(directory) {
  await mkdir(directory, { recursive: true, mode: 0o700 })
  await chmod(directory, 0o700).catch(() => {})
  return directory
}

export async function createDownloadStaging(downloadDir) {
  await ensurePrivateDirectory(downloadDir)
  const staging = path.join(downloadDir, `.staging-${process.pid}-${randomUUID().slice(0, 8)}`)
  await ensurePrivateDirectory(staging)
  return staging
}

export async function removeDirectory(directory) {
  if (directory)
    await rm(directory, { recursive: true, force: true }).catch(() => {})
}

// Keeps a readable base name: no directories, control characters, reserved
// characters or leading dots, bounded length, and a fallback when nothing is left.
export function sanitizeFileName(raw, fallback = 'download') {
  let name = String(raw || '').normalize('NFC')
  name = name.split(/[/\\]/).pop() || ''
  name = [...name].map(char => (char.charCodeAt(0) < 0x20 || char.charCodeAt(0) === 0x7F || '<>:"|?*'.includes(char) ? '_' : char)).join('')
  name = name.replace(/^[.\s]+/, '').replace(/[.\s]+$/, '')
  if (!name)
    name = fallback
  if (name.length > MAX_FILE_NAME_LENGTH) {
    const ext = path.extname(name).slice(0, 16)
    name = `${name.slice(0, MAX_FILE_NAME_LENGTH - ext.length)}${ext}`
  }

  return name
}

// Atomically claims `name`, `name (1)`, `name (2)`… in `directory` and returns the path.
export async function reserveUniquePath(directory, fileName) {
  const ext = path.extname(fileName)
  const stem = ext ? fileName.slice(0, -ext.length) : fileName
  for (let index = 0; index < 1000; index++) {
    const candidate = path.join(directory, index === 0 ? fileName : `${stem} (${index})${ext}`)
    try {
      const handle = await open(candidate, 'wx', 0o600)
      await handle.close()
      return candidate
    }
    catch (error) {
      if (error?.code !== 'EEXIST')
        throw error
    }
  }

  return path.join(directory, `${stem}-${randomUUID().slice(0, 8)}${ext}`)
}

function isInside(child, parent) {
  const relative = path.relative(parent, child)
  return relative === '' || (!relative.startsWith('..') && !path.isAbsolute(relative))
}

// Resolves and checks files the agent wants to upload: regular files only,
// bounded count and sizes, never inside the plaintext browser profile.
export async function validateUploadPaths(paths, { forbiddenRoots = [], cwd = process.cwd() } = {}) {
  if (!Array.isArray(paths) || paths.length === 0)
    throw new Error('browser_upload requires at least one file path.')
  if (paths.length > MAX_UPLOAD_FILES)
    throw new Error(`browser_upload accepts at most ${MAX_UPLOAD_FILES} files.`)
  const roots = []
  for (const root of forbiddenRoots.filter(Boolean))
    roots.push(await realpath(root).catch(() => path.resolve(root)))

  const files = []
  let total = 0
  for (const raw of paths) {
    if (typeof raw !== 'string' || !raw.trim())
      throw new Error('Each upload path must be a non-empty string.')
    const resolved = path.resolve(cwd, raw)
    let real
    try {
      real = await realpath(resolved)
    }
    catch {
      throw new Error(`Upload file not found: ${raw}`)
    }

    if (roots.some(root => isInside(real, root)))
      throw new Error('Uploading files from the browser profile is forbidden.')
    const info = await lstat(real)
    if (!info.isFile())
      throw new Error(`Upload path is not a regular file: ${raw}`)
    if (info.size > MAX_UPLOAD_FILE_BYTES)
      throw new Error(`Upload file exceeds ${MAX_UPLOAD_FILE_BYTES / 1024 / 1024} MiB: ${raw}`)
    total += info.size
    if (total > MAX_UPLOAD_TOTAL_BYTES)
      throw new Error(`Upload files exceed ${MAX_UPLOAD_TOTAL_BYTES / 1024 / 1024} MiB in total.`)
    files.push({ path: real, fileName: path.basename(real), sizeBytes: info.size })
  }

  return files
}
