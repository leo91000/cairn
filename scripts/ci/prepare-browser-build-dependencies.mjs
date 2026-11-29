import { spawnSync } from 'node:child_process'
import { readFileSync, writeFileSync } from 'node:fs'
import path from 'node:path'
import process from 'node:process'
import { pathToFileURL } from 'node:url'

const sourceFile = '/etc/apt/sources.list.d/ubuntu.sources'
const azureUbuntuHost = 'azure.archive.ubuntu.com'
const mirrorLists = [
  {
    file: '/etc/apt/cairn-browser-archive.mirrors',
    canonicalHost: 'archive.ubuntu.com',
    suites: ['noble', 'noble-updates', 'noble-backports'],
  },
  {
    file: '/etc/apt/cairn-browser-security.mirrors',
    canonicalHost: 'security.ubuntu.com',
    suites: ['noble-security'],
  },
]

// Keep the canonical route when responsive. Probe the actual InRelease
// downloads so a stalled route can use Azure for the whole pocket group
// instead of costing APT a timeout per file. Only APT authenticates downloads.
const selectMirrors = String.raw`
indexes_reachable() {
  local host=$1 suite response
  shift
  for suite in "$@"; do
    response=$(curl --disable --proto '=https' --silent --max-time 4 \
      --output /dev/null --write-out '%{response_code}' \
      "https://$host/ubuntu/dists/$suite/InRelease") || return 1
    [ "$response" = 200 ] || return 1
  done
}
prefer_responsive_mirror() {
  local list=$1 canonical=$2
  shift 2
  if indexes_reachable "$canonical" "$@" || ! indexes_reachable ${azureUbuntuHost} "$@"; then
    return 0
  fi
  printf 'https://%s/ubuntu/\tpriority:1\nhttps://%s/ubuntu/\tpriority:2\n' ${azureUbuntuHost} "$canonical" > "$list"
  printf 'Preferring Ubuntu mirror %s for %s\n' ${azureUbuntuHost} "$*"
}
`

const dependencyCommand = [
  selectMirrors,
  ...mirrorLists.map(({ canonicalHost, suites }, i) => `prefer_responsive_mirror "$${i + 1}" ${canonicalHost} ${suites.join(' ')}`),
  'apt-get -o Acquire::Retries=0 -o Acquire::https::Timeout=20 -o APT::Update::Error-Mode=any update -qq',
  'apt-get -o Acquire::Retries=0 -o Acquire::https::Timeout=20 install -y --no-install-recommends build-essential curl libclang-dev libssl-dev pkg-config',
].join('\n')

function sourceMirrorList(value) {
  const existing = mirrorLists.find(({ file }) => value === `mirror+file:${file}`)
  if (existing)
    return existing

  let source
  try {
    source = new URL(value)
  }
  catch {
    throw new Error('CI_BROWSER_PACKAGES_UNSUPPORTED_SOURCES')
  }

  if (!['http:', 'https:'].includes(source.protocol)
    || source.port || source.username || source.password || source.search || source.hash
    || !['/ubuntu', '/ubuntu/'].includes(source.pathname)) {
    throw new Error('CI_BROWSER_PACKAGES_UNSUPPORTED_SOURCES')
  }

  const host = source.hostname === azureUbuntuHost ? 'archive.ubuntu.com' : source.hostname
  return mirrorLists.find(({ canonicalHost }) => host === canonicalHost)
}

export function browserUbuntuSources(contents) {
  // Refuse source shapes outside the two signed Ubuntu entries in the pinned image.
  if (contents.match(/^URIs:/gim)?.length !== mirrorLists.length
    || /^URIs:[^\n]*\n(?:[ \t]*#[^\n]*\n)*[ \t]+\S/im.test(contents)) {
    throw new Error('CI_BROWSER_PACKAGES_UNSUPPORTED_SOURCES')
  }

  const seen = new Set()
  const normalized = contents.replace(/^URIs:[ \t]*(\S+)[ \t]*$/gim, (_line, value) => {
    const mirror = sourceMirrorList(value)
    if (!mirror || seen.has(mirror))
      throw new Error('CI_BROWSER_PACKAGES_UNSUPPORTED_SOURCES')
    seen.add(mirror)
    return `URIs: mirror+file:${mirror.file}`
  })
  if (seen.size !== mirrorLists.length)
    throw new Error('CI_BROWSER_PACKAGES_UNSUPPORTED_SOURCES')
  return normalized
}

export function prepareBrowserBuildDependencies({
  run = spawnSync,
  read = readFileSync,
  write = writeFileSync,
  timeoutSeconds = 180,
} = {}) {
  if (!Number.isFinite(timeoutSeconds) || timeoutSeconds <= 0 || timeoutSeconds > 180)
    throw new Error('CI_BROWSER_PACKAGES_INVALID_BUDGET')
  const os = read('/etc/os-release', 'utf8')
  if (!/^ID=ubuntu$/m.test(os) || !/^VERSION_ID="?24\.04"?$/m.test(os))
    throw new Error('CI_BROWSER_PACKAGES_UNSUPPORTED_HOST')
  const normalized = browserUbuntuSources(read(sourceFile, 'utf8'))
  for (const { file, canonicalHost } of mirrorLists)
    write(file, `https://${canonicalHost}/ubuntu/\tpriority:1\nhttps://${azureUbuntuHost}/ubuntu/\tpriority:2\n`)
  write(sourceFile, normalized)

  // The cap covers mirror selection, package acquisition and configuration.
  // GNU timeout owns the apt/dpkg process group.
  const args = [
    '--signal=TERM',
    '--kill-after=5s',
    `${timeoutSeconds}s`,
    'bash',
    '-euc',
    dependencyCommand,
    'cairn-browser-packages',
    ...mirrorLists.map(({ file }) => file),
  ]
  const result = run('timeout', args, { stdio: 'inherit' })
  if (result.error || result.status !== 0)
    throw new Error(result.status === 124 || result.status === 137 ? 'CI_BROWSER_PACKAGES_TIMEOUT' : 'CI_BROWSER_PACKAGES_FAILED')
}

if (process.argv[1] && import.meta.url === pathToFileURL(path.resolve(process.argv[1])).href) {
  try {
    prepareBrowserBuildDependencies()
  }
  catch (error) {
    console.error(error instanceof Error && /^CI_BROWSER_PACKAGES_[A-Z_]+$/.test(error.message) ? error.message : 'CI_BROWSER_PACKAGES_FAILED')
    process.exitCode = 1
  }
}
