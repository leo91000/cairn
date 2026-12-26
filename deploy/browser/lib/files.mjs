// File transfer helpers for cairn_browser downloads and uploads.
// Downloads land in an agent-readable directory outside the persistent profile;
// uploads read local files the agent names. Both are bounded in count and size.

import { Buffer } from 'node:buffer'
import { randomUUID } from 'node:crypto'
import {
  chmod,
  copyFile,
  link,
  lstat,
  mkdir,
  open,
  readFile,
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
export const MAX_SECRET_FILE_BYTES = 64 * 1024
const ENV_KEY_RE = /^[A-Z_][\w.-]{0,199}$/i
const MAX_FILE_NAME_LENGTH = 180
const MAX_FILE_NAME_BYTES = 255
// Inline PDFs may gain an extension, and the longest duplicate suffix is "-xxxxxxxx".
const MAX_DOWNLOAD_NAME_BYTES = MAX_FILE_NAME_BYTES - '.pdf'.length - '-xxxxxxxx'.length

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

function fileNamePrefix(value, maxLength, maxBytes) {
  let length = 0
  for (const char of value) {
    maxBytes -= Buffer.byteLength(char)
    if (maxBytes < 0 || length + char.length > maxLength)
      break
    length += char.length
  }

  return value.slice(0, length)
}

// Keeps a readable base name: no directories, control characters, reserved
// characters or leading dots, bounded length, and a fallback when nothing is left.
export function sanitizeFileName(raw, fallback = 'download', maxBytes = MAX_DOWNLOAD_NAME_BYTES) {
  let name = String(raw || '').normalize('NFC')
  name = name.split(/[/\\]/).pop() || ''
  name = [...name].map(char => (char.charCodeAt(0) < 0x20 || char.charCodeAt(0) === 0x7F || '<>:"|?*'.includes(char) ? '_' : char)).join('')
  name = name.replace(/^[.\s]+/, '').replace(/[.\s]+$/, '')
  if (!name)
    name = fallback
  if (name.length > MAX_FILE_NAME_LENGTH || Buffer.byteLength(name) > maxBytes) {
    const ext = fileNamePrefix(path.extname(name), 16, maxBytes)
    const stem = fileNamePrefix(name, MAX_FILE_NAME_LENGTH - ext.length, maxBytes - Buffer.byteLength(ext))
    name = stem + ext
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

export function isInside(child, parent) {
  const relative = path.relative(parent, child)
  // "..secrets" is a name inside the parent; only a ".." component leaves it.
  return relative === '' || (relative.split(path.sep)[0] !== '..' && !path.isAbsolute(relative))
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
    files.push({ path: real, fileName: sanitizeFileName(path.basename(real), 'upload', MAX_FILE_NAME_BYTES), sizeBytes: info.size })
  }

  return files
}

// Reads a secret for browser_fill from a local file: the whole file without its final
// line break, or one KEY of a .env file. Errors name the path or key, never content.
export async function readSecretFile({ file, key } = {}, { forbiddenRoots = [], cwd = process.cwd() } = {}) {
  if (typeof file !== 'string' || !file.trim() || file.length > 4096)
    throw new Error('secret.file must be a local file path.')
  if (key !== undefined && (typeof key !== 'string' || !ENV_KEY_RE.test(key)))
    throw new Error('secret.key must be an environment variable name such as INDY_PASSWORD.')
  const roots = []
  for (const root of forbiddenRoots.filter(Boolean))
    roots.push(await realpath(root).catch(() => path.resolve(root)))
  let real
  try {
    real = await realpath(path.resolve(cwd, file))
  }
  catch {
    throw new Error(`Secret file not found: ${file}`)
  }

  if (roots.some(root => isInside(real, root)))
    throw new Error('Reading secrets from browser profile or transfer files is forbidden.')
  const info = await lstat(real)
  if (!info.isFile())
    throw new Error(`Secret file is not a regular file: ${file}`)
  if (info.size > MAX_SECRET_FILE_BYTES)
    throw new Error(`Secret file exceeds ${MAX_SECRET_FILE_BYTES / 1024} KiB: ${file}`)
  const content = (await readFile(real, 'utf8')).replace(/^\uFEFF/, '')
  const value = key === undefined ? content.replace(/\r?\n$/, '') : parseEnvValue(content, key)
  if (value === undefined)
    throw new Error(`Key ${key} was not found in ${file}.`)
  if (value === '')
    throw new Error(key === undefined ? `Secret file is empty: ${file}` : `Key ${key} is empty in ${file}.`)
  return value
}

// Returns the last assignment of `key` in .env syntax: optional `export`, single
// quotes taken literally, double quotes with \n, \r, \t, \" and \\ escapes, and
// unquoted values trimmed and cut at an inline " #" comment.
export function parseEnvValue(content, key) {
  let found
  for (const rawLine of String(content).split(/\r?\n/)) {
    const line = rawLine.replace(/^\s*(?:export\s+)?/, '')
    if (!line || line.startsWith('#'))
      continue
    const separator = line.indexOf('=')
    if (separator < 1 || line.slice(0, separator).trim() !== key)
      continue
    const raw = line.slice(separator + 1).trim()
    const quote = raw[0]
    if ((quote === '"' || quote === '\'') && raw.length > 1 && raw.lastIndexOf(quote) > 0) {
      const inner = raw.slice(1, raw.lastIndexOf(quote))
      found = quote === '\''
        ? inner
        : inner.replace(/\\([nrt"\\])/g, (_, c) => ({ n: '\n', r: '\r', t: '\t' })[c] ?? c)
    }
    else {
      found = raw.replace(/\s+#.*$/, '')
    }
  }

  return found
}

// Websites receive the sanitized name. Files whose name changes are linked (or
// copied) under that name into a private staging directory, which must outlive
// the form submission; the caller removes it when the browser closes.
export async function stageUploadFiles(files, stagingRoot) {
  const staged = []
  for (const file of files) {
    if (file.fileName === path.basename(file.path)) {
      staged.push(file.path)
      continue
    }

    const directory = path.join(stagingRoot, randomUUID().slice(0, 8))
    await ensurePrivateDirectory(directory)
    const target = path.join(directory, file.fileName)
    try {
      await link(file.path, target)
    }
    catch {
      await copyFile(file.path, target)
    }

    staged.push(target)
  }

  return staged
}
