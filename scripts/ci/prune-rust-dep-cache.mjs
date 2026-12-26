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

function extractManifestTargets(manifest) {
  const names = new Set()
  const pkgMatch = /\[package\][\s\S]*?(?:\n\[|$)/.exec(manifest)
  if (pkgMatch) {
    const nameMatch = /^\s*name\s*=\s*"([^"]+)"/m.exec(pkgMatch[0])
    if (nameMatch)
      names.add(nameMatch[1])
  }

  for (const section of manifest.matchAll(/\[\[(?:bin|test|example|bench)\]\][\s\S]*?(?=\n\[|$)/g)) {
    const nameMatch = /^\s*name\s*=\s*"([^"]+)"/m.exec(section[0])
    if (nameMatch)
      names.add(nameMatch[1])
  }

  return names
}

export function workspaceTargetNames(repoRoot = process.cwd()) {
  const rootTomlPath = path.join(repoRoot, 'Cargo.toml')
  const members = extractMembers(readFileSync(rootTomlPath, 'utf8'))
  const names = new Set()

  for (const member of members) {
    const memberDir = path.join(repoRoot, member)
    const manifestPath = path.join(memberDir, 'Cargo.toml')
    if (existsSync(manifestPath)) {
      for (const name of extractManifestTargets(readFileSync(manifestPath, 'utf8')))
        names.add(name)
    }

    for (const sub of ['examples', 'tests', 'benches']) {
      const subDir = path.join(memberDir, sub)
      if (!existsSync(subDir))
        continue
      for (const entry of readdirSync(subDir, { withFileTypes: true })) {
        if (entry.isFile() && entry.name.endsWith('.rs'))
          names.add(entry.name.slice(0, -3))
        else if (entry.isDirectory() && existsSync(path.join(subDir, entry.name, 'main.rs')))
          names.add(entry.name)
      }
    }
  }

  const prefixes = new Set()
  for (const name of names) {
    prefixes.add(name)
    prefixes.add(name.replaceAll('-', '_'))
  }

  return [...prefixes].sort()
}

function matchesWorkspaceEntry(entryName, workspacePrefixes) {
  for (const prefix of workspacePrefixes) {
    if (
      entryName === prefix
      || entryName.startsWith(`${prefix}-`)
      || entryName.startsWith(`${prefix}.`)
      || entryName.startsWith(`lib${prefix}-`)
      || entryName.startsWith(`lib${prefix}.`)
    ) {
      return true
    }
  }

  return false
}

export function pruneWorkspaceArtifacts(targetProfileDir, workspacePrefixes) {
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

  for (const bucket of ['deps', 'build', '.fingerprint']) {
    const bucketDir = path.join(targetProfileDir, bucket)
    if (!existsSync(bucketDir))
      continue
    for (const entry of readdirSync(bucketDir, { withFileTypes: true })) {
      if (matchesWorkspaceEntry(entry.name, workspacePrefixes)) {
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
  const prefixes = workspaceTargetNames(repoRoot)
  const { removed } = pruneWorkspaceArtifacts(targetProfileDir, prefixes)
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
    workspacePrefixCount: prefixes.length,
  }
}

if (process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  const result = evaluateAndPruneCache()
  const mib = (result.bytes / (1024 * 1024)).toFixed(1)
  const limitMib = (result.maxBytes / (1024 * 1024)).toFixed(0)
  console.log(`Pruned ${result.removed} workspace entries across ${result.workspacePrefixCount} target prefixes; remaining dependency cache is ${mib} MiB (limit ${limitMib} MiB, should_save=${result.withinLimit})`)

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
