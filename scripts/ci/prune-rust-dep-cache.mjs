import {
  appendFileSync,
  existsSync,
  lstatSync,
  readdirSync,
  readFileSync,
  rmSync,
} from 'node:fs'
import os from 'node:os'
import path from 'node:path'
import process from 'node:process'
import { fileURLToPath } from 'node:url'

export const MAX_CACHE_BYTES = 4 * 1024 * 1024 * 1024

function extractMembers(rootToml) {
  const match = /\[workspace\][\s\S]*?members\s*=\s*\[([\s\S]*?)\]/.exec(rootToml)
  if (!match)
    return []
  return [...match[1].matchAll(/"([^"]+)"/g)].map(entry => entry[1])
}

function parseAutoFlag(packageSection, flag) {
  const match = new RegExp(`^\\s*${flag}\\s*=\\s*(true|false)\\b`, 'm').exec(packageSection)
  return match ? match[1] === 'true' : true
}

function parseManifest(manifest) {
  const packageNames = new Set()
  const targetNames = new Set()
  const auto = {
    autobins: true,
    autoexamples: true,
    autotests: true,
    autobenches: true,
  }

  const pkgMatch = /\[package\][\s\S]*?(?=\n\[|$)/.exec(manifest)
  if (pkgMatch) {
    const pkgSection = pkgMatch[0]
    const nameMatch = /^\s*name\s*=\s*"([^"]+)"/m.exec(pkgSection)
    if (nameMatch) {
      packageNames.add(nameMatch[1])
      targetNames.add(nameMatch[1])
    }

    for (const flag of Object.keys(auto))
      auto[flag] = parseAutoFlag(pkgSection, flag)
  }

  const libMatch = /\[lib\][\s\S]*?(?=\n\[|$)/.exec(manifest)
  if (libMatch) {
    const nameMatch = /^\s*name\s*=\s*"([^"]+)"/m.exec(libMatch[0])
    if (nameMatch)
      targetNames.add(nameMatch[1])
  }

  for (const section of manifest.matchAll(/\[\[(?:bin|test|example|bench)\]\][\s\S]*?(?=\n\[|$)/g)) {
    const nameMatch = /^\s*name\s*=\s*"([^"]+)"/m.exec(section[0])
    if (nameMatch)
      targetNames.add(nameMatch[1])
  }

  return { packageNames, targetNames, auto }
}

function collectAutoTargets(directory) {
  const found = []
  if (!existsSync(directory))
    return found
  for (const entry of readdirSync(directory, { withFileTypes: true })) {
    if (entry.isFile() && entry.name.endsWith('.rs'))
      found.push(entry.name.slice(0, -3))
    else if (entry.isDirectory() && existsSync(path.join(directory, entry.name, 'main.rs')))
      found.push(entry.name)
  }

  return found
}

function expandVariants(names) {
  const expanded = new Set()
  for (const name of names) {
    expanded.add(name)
    expanded.add(name.replaceAll('-', '_'))
  }

  return [...expanded].sort()
}

export function workspaceTargets(repoRoot = process.cwd()) {
  const rootTomlPath = path.join(repoRoot, 'Cargo.toml')
  const members = extractMembers(readFileSync(rootTomlPath, 'utf8'))
  const packageNames = new Set()
  const targetNames = new Set()

  for (const member of members) {
    const memberDir = path.join(repoRoot, member)
    const manifestPath = path.join(memberDir, 'Cargo.toml')
    if (!existsSync(manifestPath))
      continue

    const parsed = parseManifest(readFileSync(manifestPath, 'utf8'))
    for (const name of parsed.packageNames)
      packageNames.add(name)
    for (const name of parsed.targetNames)
      targetNames.add(name)

    const autoDirs = [
      ['autobins', path.join(memberDir, 'src', 'bin')],
      ['autoexamples', path.join(memberDir, 'examples')],
      ['autotests', path.join(memberDir, 'tests')],
      ['autobenches', path.join(memberDir, 'benches')],
    ]
    for (const [flag, dir] of autoDirs) {
      if (!parsed.auto[flag])
        continue
      for (const discovered of collectAutoTargets(dir))
        targetNames.add(discovered)
    }
  }

  return {
    packagePrefixes: expandVariants(packageNames),
    targetPrefixes: expandVariants(targetNames),
  }
}

function escapeRegExp(value) {
  return value.replaceAll(/[.*+?^${}()|[\]\\]/g, '\\$&')
}

function buildEntryMatchers(prefixes, { includeLib = false } = {}) {
  return prefixes.map((prefix) => {
    const escaped = escapeRegExp(prefix)
    const lead = includeLib ? `(?:lib)?${escaped}` : escaped
    // Cargo hashes target artifacts and build/fingerprint dirs with a 16-hex-char metadata suffix.
    return new RegExp(`^${lead}(?:-[0-9a-f]{16})?(?:\\..+)?$`)
  })
}

function matchesAny(entryName, matchers) {
  return matchers.some(pattern => pattern.test(entryName))
}

export function pruneWorkspaceArtifacts(targetProfileDir, { packagePrefixes, targetPrefixes }) {
  let removed = 0
  if (!existsSync(targetProfileDir))
    return { removed }

  for (const ephemeral of ['incremental', 'examples']) {
    const full = path.join(targetProfileDir, ephemeral)
    if (existsSync(full)) {
      rmSync(full, { recursive: true, force: true })
      removed++
    }
  }

  // Remove top-level compiled binaries, .d files, and scratch artifacts directly inside target/<profile>/.
  for (const entry of readdirSync(targetProfileDir, { withFileTypes: true })) {
    if (entry.isFile() || entry.isSymbolicLink()) {
      rmSync(path.join(targetProfileDir, entry.name), { force: true })
      removed++
    }
  }

  const bucketMatchers = [
    ['deps', buildEntryMatchers(targetPrefixes, { includeLib: true })],
    ['build', buildEntryMatchers(packagePrefixes)],
    ['.fingerprint', buildEntryMatchers(packagePrefixes)],
  ]

  for (const [bucket, matchers] of bucketMatchers) {
    const bucketDir = path.join(targetProfileDir, bucket)
    if (!existsSync(bucketDir))
      continue
    for (const entry of readdirSync(bucketDir, { withFileTypes: true })) {
      if (matchesAny(entry.name, matchers)) {
        rmSync(path.join(bucketDir, entry.name), { recursive: true, force: true })
        removed++
      }
    }
  }

  return { removed }
}

export function directoryBytes(paths) {
  let total = 0
  const stack = [...paths]
  while (stack.length > 0) {
    const current = stack.pop()
    if (!existsSync(current))
      continue
    const stat = lstatSync(current)
    if (stat.isSymbolicLink())
      continue
    if (stat.isFile()) {
      total += stat.size
      continue
    }

    if (stat.isDirectory()) {
      for (const entry of readdirSync(current))
        stack.push(path.join(current, entry))
    }
  }

  return total
}

export function evaluateAndPruneCache({
  repoRoot = process.cwd(),
  targetProfileDir = path.join(repoRoot, 'target', 'debug'),
  cargoRegistryCacheDir = path.join(process.env.CARGO_HOME || path.join(os.homedir(), '.cargo'), 'registry', 'cache'),
  maxBytes = MAX_CACHE_BYTES,
} = {}) {
  const targets = workspaceTargets(repoRoot)
  const { removed } = pruneWorkspaceArtifacts(targetProfileDir, targets)
  const bytes = directoryBytes([
    cargoRegistryCacheDir,
    path.join(targetProfileDir, 'deps'),
    path.join(targetProfileDir, 'build'),
    path.join(targetProfileDir, '.fingerprint'),
  ])
  const withinLimit = bytes > 0 && bytes <= maxBytes
  return {
    removed,
    bytes,
    maxBytes,
    withinLimit,
    workspacePackageCount: targets.packagePrefixes.length,
    workspaceTargetCount: targets.targetPrefixes.length,
  }
}

if (process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  const result = evaluateAndPruneCache()
  const mib = (result.bytes / (1024 * 1024)).toFixed(1)
  const limitMib = (result.maxBytes / (1024 * 1024)).toFixed(0)
  console.log(`Pruned ${result.removed} workspace entries (${result.workspacePackageCount} package / ${result.workspaceTargetCount} target prefixes); remaining dependency cache is ${mib} MiB (limit ${limitMib} MiB, should_save=${result.withinLimit})`)

  if (process.env.GITHUB_OUTPUT) {
    appendFileSync(
      process.env.GITHUB_OUTPUT,
      [
        `should_save=${result.withinLimit}`,
        `bytes=${result.bytes}`,
        `removed=${result.removed}`,
        '',
      ].join('\n'),
    )
  }
}
