// Collects what a Mac node installs: the coding engines and the browser driver. Runs on
// a Mac, because each engine must start once before it is published.
import { Buffer } from 'node:buffer'
import { execFileSync } from 'node:child_process'
import { createHash } from 'node:crypto'
import {
  chmod,
  copyFile,
  cp,
  mkdir,
  mkdtemp,
  readdir,
  readFile,
  rm,
  writeFile,
} from 'node:fs/promises'
import os from 'node:os'
import path from 'node:path'
import process from 'node:process'
import { fileURLToPath, pathToFileURL } from 'node:url'
import { antigravityRelease, engines } from '../../scripts/release/cli-updates.mjs'
import { createNativeBrowserArchive } from './bundle-native-browser.mjs'
import { createNativeToolsArchive, pinnedVersion } from './bundle-native-tools.mjs'

export const macosPlatform = { os: 'macos', arch: 'arm64' }
const NODE_RELEASES = 'https://nodejs.org/dist/latest-v24.x/'

// A 64-bit Mach-O file for one architecture starts with these eight bytes.
const ARM64_MACHO = Buffer.from([0xCF, 0xFA, 0xED, 0xFE, 0x0C, 0x00, 0x00, 0x01])

export function assertMacExecutable(name, bytes) {
  if (!bytes.subarray(0, 8).equals(ARM64_MACHO))
    throw new Error(`Not an Apple silicon executable: ${name}`)
}

/** The digest of one file in a `sha256sum` listing. */
export function listedDigest(listing, matches) {
  const entries = listing.split('\n')
    .map(line => line.trim().split(/\s+/))
    .filter(([digest, name]) => /^[0-9a-f]{64}$/.test(digest) && name && matches(name))
  if (entries.length !== 1)
    throw new Error('The release does not list exactly one matching archive.')
  const [digest, name] = entries[0]
  return { digest, name }
}

async function fetched(url) {
  const response = await fetch(url, { signal: AbortSignal.timeout(300_000) })
  if (!response.ok)
    throw new Error(`Download failed: HTTP ${response.status} for ${url}`)
  return Buffer.from(await response.arrayBuffer())
}

async function downloaded(directory, url, algorithm, digest) {
  const bytes = await fetched(url)
  if (createHash(algorithm).update(bytes).digest('hex') !== digest)
    throw new Error(`Download integrity check failed: ${url}`)
  const archive = path.join(directory, path.basename(new URL(url).pathname))
  await writeFile(archive, bytes)
  return archive
}

/** Unpacks into a new directory. macOS `tar` also reads ZIP files. */
async function unpacked(directory, archive) {
  const target = await mkdtemp(path.join(directory, 'unpacked-'))
  execFileSync('/usr/bin/tar', ['-xf', archive, '-C', target])
  return target
}

/** npm checks each package against the digest in its registry. */
async function npmPackage(directory, specification) {
  const output = execFileSync('npm', ['pack', '--json', '--pack-destination', directory, specification], { encoding: 'utf8' })
  const [{ filename }] = JSON.parse(output)
  return await unpacked(directory, path.join(directory, filename))
}

export async function findFile(root, name) {
  const files = await readdir(root, { recursive: true, withFileTypes: true })
  const found = files.filter(entry => entry.isFile() && entry.name === name).map(entry => path.join(entry.parentPath, name))
  if (found.length !== 1)
    throw new Error(`Expected one ${name} executable, found ${found.length}.`)
  return found[0]
}

async function collectEngines(directory, versions) {
  const [codex, claude, opencode] = await Promise.all([
    npmPackage(directory, `@openai/codex@${versions.codex}-darwin-arm64`),
    npmPackage(directory, `@anthropic-ai/claude-code-darwin-arm64@${versions.claude}`),
    npmPackage(directory, `@opencode/cli-darwin-arm64@${versions.opencode}`),
  ])

  const node = listedDigest((await fetched(`${NODE_RELEASES}SHASUMS256.txt`)).toString(), name => /^node-v24\.\d+\.\d+-darwin-arm64\.tar\.gz$/.test(name))
  const nodeArchive = await downloaded(directory, NODE_RELEASES + node.name, 'sha256', node.digest)

  const releases = `https://github.com/cli/cli/releases/download/v${versions.gh}/`
  const checksums = (await fetched(`${releases}gh_${versions.gh}_checksums.txt`)).toString()
  const gh = listedDigest(checksums, name => name === `gh_${versions.gh}_macOS_arm64.zip`)
  const ghArchive = await downloaded(directory, releases + gh.name, 'sha256', gh.digest)

  // Google's manifest for Macs can name another release than the Linux one for a short time.
  const antigravity = await antigravityRelease({ ...engines.antigravity, ...engines.antigravity.macos })
  const agyArchive = await downloaded(directory, antigravity.url, 'sha512', antigravity.sha512)

  return {
    versions: { ...versions, agy: antigravity.version },
    sources: {
      'codex': await findFile(codex, 'codex'),
      'codex-code-mode-host': await findFile(codex, 'codex-code-mode-host'),
      'claude': await findFile(claude, 'claude'),
      'opencode': await findFile(opencode, 'opencode'),
      'node': await findFile(await unpacked(directory, nodeArchive), 'node'),
      'gh': await findFile(await unpacked(directory, ghArchive), 'gh'),
      'agy': await findFile(await unpacked(directory, agyArchive), 'antigravity'),
    },
  }
}

async function bundleTools(directory, output, requested) {
  const { sources, versions } = await collectEngines(directory, requested)
  const stage = path.join(directory, 'tools')
  await mkdir(path.join(stage, 'bin'), { recursive: true })
  const home = path.join(directory, 'home')
  await mkdir(home)
  const files = []
  for (const [name, source] of Object.entries(sources)) {
    const destination = path.join(stage, 'bin', name)
    await copyFile(source, destination)
    await chmod(destination, 0o555)
    const bytes = await readFile(destination)
    assertMacExecutable(name, bytes)
    const reported = execFileSync(destination, [name === 'codex-code-mode-host' ? '--help' : '--version'], {
      encoding: 'utf8',
      env: { PATH: '/usr/bin:/bin', HOME: home, AGY_CLI_DISABLE_AUTO_UPDATE: 'true' },
      timeout: 60_000,
    })
    if (versions[name])
      pinnedVersion(name, reported, versions[name])
    files.push({ path: `bin/${name}`, size: bytes.length, sha256: createHash('sha256').update(bytes).digest('hex') })
  }

  await copyFile(await createNativeToolsArchive(stage, files, macosPlatform), path.join(output, 'tools.zip'))
}

async function bundleBrowser(directory, output, patchright) {
  const source = path.join(directory, 'browser-source')
  await cp(fileURLToPath(new URL('../browser', import.meta.url)), source, { recursive: true })
  execFileSync('npm', ['install', '--prefix', source, '--no-save', '--omit=dev', `patchright@${patchright}`], { stdio: 'inherit' })
  const archive = await createNativeBrowserArchive(source, path.join(directory, 'browser'), patchright, macosPlatform)
  await copyFile(archive, path.join(output, 'browser.zip'))
}

async function main() {
  const output = path.resolve(process.argv[2] ?? fileURLToPath(new URL('macos', import.meta.url)))
  const versions = Object.fromEntries(['codex', 'claude', 'opencode', 'gh', 'patchright'].map((name) => {
    const version = process.env[`${name.toUpperCase()}_VERSION`] ?? ''
    if (!/^\d+\.\d+\.\d+$/.test(version))
      throw new Error(`Missing ${name.toUpperCase()}_VERSION.`)
    return [name, version]
  }))
  const { patchright, ...tools } = versions
  const directory = await mkdtemp(path.join(os.tmpdir(), 'cairn-macos-bundle-'))
  try {
    await mkdir(output, { recursive: true })
    await bundleTools(directory, output, tools)
    await bundleBrowser(directory, output, patchright)
  }
  finally {
    await rm(directory, { recursive: true, force: true })
  }
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  main().catch((error) => {
    process.stderr.write(`${error.message}\n`)
    process.exitCode = 1
  })
}
