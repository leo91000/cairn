import { Buffer } from 'node:buffer'
import { execFileSync } from 'node:child_process'
import { createHash } from 'node:crypto'
import {
  chmod,
  lstat,
  mkdir,
  readdir,
  readFile,
  realpath,
  stat,
  writeFile,
} from 'node:fs/promises'
import path from 'node:path'
import process from 'node:process'
import { pathToFileURL } from 'node:url'
import { linuxPlatform } from './bundle-native-tools.mjs'

// Admission limits enforced by native-host.py and crates/installation/src/native/releases.rs.
export const nativeBrowserBundle = {
  extractedBytes: 1024 * 1024 ** 2,
  manifestBytes: 4 * 1024 ** 2,
  compressedBytes: 512 * 1024 ** 2,
}

export function validateNativeBrowserBundleBudget({ extractedBytes, manifestBytes, compressedBytes }) {
  const sizes = [extractedBytes, manifestBytes, ...(compressedBytes === undefined ? [] : [compressedBytes])]
  if (sizes.some(size => !Number.isSafeInteger(size) || size <= 0))
    throw new Error('Invalid native browser bundle sizes.')
  if (extractedBytes > nativeBrowserBundle.extractedBytes)
    throw new Error('Native browser bundle exceeds extracted size budget.')
  if (manifestBytes > nativeBrowserBundle.manifestBytes)
    throw new Error('Native browser manifest exceeds limit.')
  if (compressedBytes > nativeBrowserBundle.compressedBytes)
    throw new Error('Native browser bundle exceeds download size budget.')
}

async function collectFiles(rootDir) {
  const resolvedRoot = await realpath(rootDir)
  const files = []

  async function walk(currentDir, prefix) {
    const entries = await readdir(currentDir, { withFileTypes: true })
    entries.sort((a, b) => a.name.localeCompare(b.name))
    for (const entry of entries) {
      const relative = prefix ? `${prefix}/${entry.name}` : entry.name
      const fullPath = path.join(currentDir, entry.name)
      const linkInfo = await lstat(fullPath)
      if (linkInfo.isSymbolicLink()) {
        // Dereference in-tree symlinks only; skip npm .bin shims not needed at runtime.
        if (relative.startsWith('node_modules/.bin/'))
          continue
        const target = await realpath(fullPath).catch(() => null)
        if (!target || (target !== resolvedRoot && !target.startsWith(`${resolvedRoot}${path.sep}`)))
          throw new Error(`Browser bundle symlink escapes root: ${relative}`)
        const targetInfo = await stat(target)
        if (targetInfo.isDirectory()) {
          await walk(target, relative)
        }
        else if (targetInfo.isFile()) {
          const bytes = await readFile(target)
          files.push({
            path: relative,
            source: target,
            size: bytes.length,
            mode: (targetInfo.mode & 0o111) ? '0555' : '0444',
            sha256: createHash('sha256').update(bytes).digest('hex'),
          })
        }

        continue
      }

      if (linkInfo.isDirectory()) {
        if (relative === 'node_modules/.bin')
          continue
        await walk(fullPath, relative)
        continue
      }

      if (!linkInfo.isFile())
        continue
      const bytes = await readFile(fullPath)
      files.push({
        path: relative,
        source: fullPath,
        size: bytes.length,
        mode: (linkInfo.mode & 0o111) ? '0555' : '0444',
        sha256: createHash('sha256').update(bytes).digest('hex'),
      })
    }
  }

  await walk(resolvedRoot, '')
  return files
}

export async function createNativeBrowserArchive(sourceDir, outputPrefix, patchrightVersion, platform = linuxPlatform) {
  const collected = await collectFiles(sourceDir)
  if (!collected.some(entry => entry.path === 'mcp-server.mjs'))
    throw new Error('Browser bundle is missing mcp-server.mjs.')
  // A Mac uses its installed Google Chrome: copying an app would break its signature.
  if (platform.os === 'linux' && !collected.some(entry => entry.path === 'chrome/chrome'))
    throw new Error('Browser bundle is missing Google Chrome under chrome/.')

  const manifestFiles = collected.map(({
    path: filePath,
    size,
    mode,
    sha256,
  }) => ({
    path: filePath,
    size,
    mode,
    sha256,
  }))
  const manifest = `${JSON.stringify({
    version: 1,
    ...platform,
    patchright: patchrightVersion,
    files: manifestFiles,
  })}\n`
  const manifestBytes = Buffer.byteLength(manifest)
  const extractedBytes = manifestFiles.reduce((sum, entry) => sum + entry.size, manifestBytes)
  validateNativeBrowserBundleBudget({ extractedBytes, manifestBytes })

  const archive = path.resolve(`${outputPrefix}.zip`)
  try {
    await stat(archive)
    throw new Error('Native browser archive already exists.')
  }
  catch (error) {
    if (error.code !== 'ENOENT')
      throw error
  }

  const stage = path.resolve(outputPrefix)
  await mkdir(stage, { recursive: true })
  for (const entry of collected) {
    const target = path.join(stage, entry.path)
    await mkdir(path.dirname(target), { recursive: true })
    await writeFile(target, await readFile(entry.source))
    await chmod(target, entry.mode === '0555' ? 0o555 : 0o444)
  }

  await writeFile(path.join(stage, 'manifest.json'), manifest)

  // Create a deterministic ZIP archive (sorted paths, fixed DOS timestamp, normalized modes)
  // so identical browser contents produce an identical SHA-256 across rebuilds and preserve
  // native-node cache reuse.
  const metadata = JSON.parse(execFileSync('/usr/bin/python3', ['-c', `
import json, pathlib, stat, sys, zipfile
stage = pathlib.Path(sys.argv[1])
archive_path = pathlib.Path(sys.argv[2])
entries = sorted(p for p in stage.rglob('*') if p.is_file())
extracted = 0
with zipfile.ZipFile(archive_path, 'w', compression=zipfile.ZIP_DEFLATED, compresslevel=6) as zf:
  for item in entries:
    rel = item.relative_to(stage).as_posix()
    data = item.read_bytes()
    extracted += len(data)
    mode = 0o555 if (item.stat().st_mode & 0o111) else 0o444
    info = zipfile.ZipInfo(filename=rel, date_time=(2025, 1, 1, 0, 0, 0))
    info.compress_type = zipfile.ZIP_DEFLATED
    info.create_system = 3
    info.external_attr = (stat.S_IFREG | mode) << 16
    zf.writestr(info, data)
print(json.dumps(dict(
  extractedBytes=extracted,
  manifestBytes=(stage / 'manifest.json').stat().st_size,
  compressedBytes=archive_path.stat().st_size,
  fileCount=len(entries),
)))
`, stage, archive], { encoding: 'utf8' }))
  validateNativeBrowserBundleBudget(metadata)
  if (metadata.extractedBytes !== extractedBytes || metadata.manifestBytes !== manifestBytes
    || metadata.fileCount !== manifestFiles.length + 1) {
    throw new Error('Native browser archive differs from its manifest.')
  }

  return archive
}

async function main() {
  const source = process.env.CAIRN_BROWSER_SOURCE || '/opt/cairn-browser'
  const output = process.env.CAIRN_NATIVE_BROWSER_OUTPUT || '/opt/cairn-native-browser'
  const version = process.env.APP_PATCHRIGHT_VERSION || ''
  if (!/^\d+\.\d+\.\d+$/.test(version))
    throw new Error('Missing APP_PATCHRIGHT_VERSION for native browser bundle.')
  await createNativeBrowserArchive(source, output, version)
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  main().catch((error) => {
    process.stderr.write(`${error.message}\n`)
    process.exitCode = 1
  })
}
