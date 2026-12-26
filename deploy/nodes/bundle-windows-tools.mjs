// Builds the tool bundle of Windows nodes on Linux, from the official Windows
// builds of the versions that this image pins (docs/NATIVE-WINDOWS.md).
import { Buffer } from 'node:buffer'
import { execFileSync } from 'node:child_process'
import { createHash } from 'node:crypto'
import {
  cp,
  mkdir,
  mkdtemp,
  readdir,
  readFile,
  rm,
  stat,
  writeFile,
} from 'node:fs/promises'
import os from 'node:os'
import path from 'node:path'
import process from 'node:process'
import { pathToFileURL } from 'node:url'

// The Windows service (native/host_release.rs) and the manager
// (native/releases.rs) enforce the same limits.
export const windowsToolBundle = {
  extractedBytes: 2048 * 1024 ** 2,
  manifestBytes: 4 * 1024 ** 2,
  compressedBytes: 768 * 1024 ** 2,
}

// GitHub publishes the digest of each release asset.
export const gitForWindows = {
  tag: 'v2.56.1.windows.2',
  asset: 'Git-2.56.1.2-64-bit.tar.bz2',
  sha256: '72af905d9b890c0d3f9d5107dad790cc9a6218d9fd66514556cb790e5ea91875',
}

// Documentation, the credential dialogs that no agent can answer, and build
// libraries that no program of the archive loads.
const GIT_EXCLUDED = [
  /(?:^|\/)git-credential-(?:manager|helper-selector)[^/]*$/,
  /(?:^|\/)(?:libSkiaSharp|libHarfBuzzSharp|av_libglesv2|msalruntime)\.dll$/,
  /(?:^|\/)(?:libLLVM-\d+|libLTO|rustc_driver-[0-9a-f]+|x64-ucrt-ruby\d+)\.dll$/,
  /^(?:mingw64|ucrt64|usr)\/share\/(?:doc|gtk-doc|info|man)\//,
  /^dev\//,
  /^tmp\//,
]

// Projects keep the line endings and links of their repository, as on Linux
// nodes. Their dependencies can exceed the historical path limit.
export const gitConfiguration = `[core]
\tsymlinks = true
\tautocrlf = false
\tlongpaths = true
[pack]
\tpackSizeLimit = 2g
[diff "astextplain"]
\ttextconv = astextplain
[filter "lfs"]
\tclean = git-lfs clean -- %f
\tsmudge = git-lfs smudge -- %f
\tprocess = git-lfs filter-process
\trequired = true
`

export function assertWindowsExecutable(name, bytes) {
  const header = bytes.length >= 64 && bytes.readUInt16LE(0) === 0x5A4D ? bytes.readUInt32LE(60) : bytes.length
  if (header + 6 > bytes.length || bytes.readUInt32LE(header) !== 0x4550 || bytes.readUInt16LE(header + 4) !== 0x8664)
    throw new Error(`Not an x86-64 Windows executable: ${name}`)
}

export function checksum(listing, name) {
  const line = listing.split('\n').map(value => value.trim().split(/\s+/)).find(([, file]) => file === name)
  if (!/^[0-9a-f]{64}$/.test(line?.[0] ?? ''))
    throw new Error(`No published checksum: ${name}`)
  return line[0]
}

export function gitFile(name) {
  return !GIT_EXCLUDED.some(pattern => pattern.test(name))
}

async function download(url) {
  const response = await fetch(url)
  if (!response.ok)
    throw new Error(`Download failed (${response.status}): ${url}`)
  return Buffer.from(await response.arrayBuffer())
}

async function verified(url, expected, target) {
  const bytes = await download(url)
  if (createHash('sha256').update(bytes).digest('hex') !== expected)
    throw new Error(`Checksum mismatch: ${url}`)
  await writeFile(target, bytes)
}

export async function inventory(target) {
  const files = []
  const entries = await readdir(target, { recursive: true, withFileTypes: true })
  for (const entry of entries) {
    if (!entry.isFile())
      continue
    const source = path.join(entry.parentPath, entry.name)
    const bytes = await readFile(source)
    files.push({
      path: path.relative(target, source).split(path.sep).join('/'),
      size: bytes.length,
      sha256: createHash('sha256').update(bytes).digest('hex'),
    })
  }

  return files.sort((a, b) => a.path < b.path ? -1 : 1)
}

export async function createWindowsToolsArchive(target, archive) {
  const files = await inventory(target)
  const manifest = `${JSON.stringify({
    version: 1,
    os: 'windows',
    arch: 'x86_64',
    files,
  })}\n`
  const extracted = files.reduce((total, entry) => total + entry.size, manifest.length)
  if (manifest.length > windowsToolBundle.manifestBytes || extracted > windowsToolBundle.extractedBytes)
    throw new Error('Windows tools exceed their extracted size budget.')
  await writeFile(path.join(target, 'manifest.json'), manifest)
  await rm(archive, { force: true })
  // -D omits directories: the service accepts only the listed files.
  execFileSync('zip', ['-q', '-r', '-D', path.resolve(archive), '.'], { cwd: target })
  const { size } = await stat(archive)
  if (size > windowsToolBundle.compressedBytes)
    throw new Error('Windows tools exceed their download size budget.')
  return { extracted, size, files: files.length }
}

async function engines(target, work, versions) {
  const packages = {
    codex: `@openai/codex@${versions.codex}`,
    claude: `@anthropic-ai/claude-code@${versions.claude}`,
    opencode: `@opencode/cli@${versions.opencode}`,
  }
  // npm checks each package against the integrity of the registry.
  execFileSync('npm', [
    'install',
    '--prefix',
    work,
    '--os=win32',
    '--cpu=x64',
    '--force',
    '--ignore-scripts',
    '--no-audit',
    '--no-fund',
    ...Object.values(packages),
  ], { stdio: ['ignore', 'ignore', 'inherit'] })
  const modules = path.join(work, 'node_modules')
  // Codex finds its companions beside and around its own directory.
  await cp(path.join(modules, '@openai/codex-win32-x64/vendor/x86_64-pc-windows-msvc'), target, {
    recursive: true,
    filter: source => !source.endsWith(`${path.sep}voice`),
  })
  await cp(path.join(modules, '@anthropic-ai/claude-code-win32-x64/claude.exe'), path.join(target, 'bin/claude.exe'))
  // The baseline build supports processors without newer instructions.
  await cp(path.join(modules, '@opencode/cli-windows-x64-baseline/bin/opencode.exe'), path.join(target, 'bin/opencode.exe'))
}

async function main() {
  const archive = process.argv[2] ?? '/opt/cairn-windows/tools.zip'
  const versions = Object.fromEntries(['codex', 'claude', 'opencode', 'gh'].map((name) => {
    const version = process.env[`APP_${name.toUpperCase()}_VERSION`] ?? ''
    if (!/^\d+\.\d+\.\d+$/.test(version))
      throw new Error(`Set APP_${name.toUpperCase()}_VERSION.`)
    return [name, version]
  }))
  // Two gigabytes of tools are extracted here.
  const work = await mkdtemp(path.join(os.tmpdir(), 'cairn-windows-tools-'))
  try {
    const target = path.join(work, 'bundle')
    await mkdir(path.join(target, 'bin'), { recursive: true })
    await mkdir(path.dirname(archive), { recursive: true })

    const node = `node-${process.version}-win-x64`
    const nodeRelease = `https://nodejs.org/dist/${process.version}`
    const gh = `gh_${versions.gh}_windows_amd64.zip`
    const ghRelease = `https://github.com/cli/cli/releases/download/v${versions.gh}`
    const git = `https://github.com/git-for-windows/git/releases/download/${gitForWindows.tag}/${gitForWindows.asset}`
    await Promise.all([
      engines(target, path.join(work, 'npm'), versions),
      download(`${nodeRelease}/SHASUMS256.txt`).then(async sums =>
        verified(`${nodeRelease}/${node}.zip`, checksum(sums.toString(), `${node}.zip`), path.join(work, 'node.zip'))),
      download(`${ghRelease}/gh_${versions.gh}_checksums.txt`).then(async sums =>
        verified(`${ghRelease}/${gh}`, checksum(sums.toString(), gh), path.join(work, 'gh.zip'))),
      verified(git, gitForWindows.sha256, path.join(work, 'git.tar.bz2')),
    ])

    // npm, npx and corepack stay beside node.exe, where their launchers look.
    execFileSync('unzip', ['-q', path.join(work, 'node.zip'), '-d', work])
    await cp(path.join(work, node), path.join(target, 'bin'), { recursive: true })
    execFileSync('unzip', ['-q', '-j', path.join(work, 'gh.zip'), 'bin/gh.exe', '-d', path.join(target, 'bin')])
    const extracted = path.join(work, 'git')
    await mkdir(extracted)
    execFileSync('tar', ['-xjf', path.join(work, 'git.tar.bz2'), '-C', extracted])
    for (const entry of await readdir(extracted, { recursive: true, withFileTypes: true })) {
      const source = path.join(entry.parentPath, entry.name)
      const name = path.relative(extracted, source)
      if (entry.isFile() && gitFile(name))
        await cp(source, path.join(target, 'git', name))
    }

    await writeFile(path.join(target, 'git/etc/gitconfig'), gitConfiguration)

    for (const name of ['bin/claude.exe', 'bin/codex.exe', 'bin/gh.exe', 'bin/node.exe', 'bin/opencode.exe', 'git/bin/bash.exe', 'git/cmd/git.exe'])
      assertWindowsExecutable(name, await readFile(path.join(target, name)))
    const bundle = await createWindowsToolsArchive(target, archive)
    process.stdout.write(`${JSON.stringify(bundle)}\n`)
  }
  finally {
    await rm(work, { recursive: true, force: true })
  }
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  main().catch((error) => {
    process.stderr.write(`${error.message}\n`)
    process.exitCode = 1
  })
}
