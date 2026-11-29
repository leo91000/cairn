import { spawnSync } from 'node:child_process'
import {
  mkdtempSync,
  readFileSync,
  rmSync,
  writeFileSync,
} from 'node:fs'
import { tmpdir } from 'node:os'
import path from 'node:path'
import process from 'node:process'
import { describe, expect, it } from 'vitest'
import { browserUbuntuSources, prepareBrowserBuildDependencies } from '../ci/prepare-browser-build-dependencies.mjs'

const sources = `# Preserve the Ubuntu signature configuration.
Types: deb
URIs: http://azure.archive.ubuntu.com/ubuntu/
Suites: noble noble-updates noble-backports
Components: main universe restricted multiverse
Signed-By: /usr/share/keyrings/ubuntu-archive-keyring.gpg

Types: deb
URIs: http://security.ubuntu.com/ubuntu/
Suites: noble-security
Components: main universe restricted multiverse
Signed-By: /usr/share/keyrings/ubuntu-archive-keyring.gpg
`
const mirrorSources = sources
  .replace('http://azure.archive.ubuntu.com/ubuntu/', 'mirror+file:/etc/apt/cairn-browser-archive.mirrors')
  .replace('http://security.ubuntu.com/ubuntu/', 'mirror+file:/etc/apt/cairn-browser-security.mirrors')
const azureHost = 'azure.archive.ubuntu.com'
const archiveHost = 'archive.ubuntu.com'
const securityHost = 'security.ubuntu.com'
const archiveSuites = ['noble', 'noble-updates', 'noble-backports']
const securitySuites = ['noble-security']

function indexURLs(host, suites) {
  return suites.map(suite => `https://${host}/ubuntu/dists/${suite}/InRelease`)
}

function runMirrorSelection({ unavailable = [], updateStatus = 0 } = {}) {
  const directory = mkdtempSync(path.join(tmpdir(), 'cairn-browser-mirrors-'))
  try {
    const log = path.join(directory, 'requests.log')
    const lists = [path.join(directory, 'archive'), path.join(directory, 'security')]
    writeFileSync(path.join(directory, 'curl'), String.raw`#!/bin/bash -eu
[[ "$*" == *'--proto =https --silent --max-time 4 --output /dev/null'* ]]
[[ "$*" != *'--head'* ]]
for url in "$@"; do :; done
printf '%s\n' "$url" >> "$MIRROR_TEST_LOG"
[[ "$MIRROR_TEST_UNAVAILABLE" != *"|$url|"* ]] || exit 28
printf '200'
`, { mode: 0o755 })
    writeFileSync(path.join(directory, 'apt-get'), String.raw`#!/bin/bash -eu
if [[ "$*" == *'APT::Update::Error-Mode=any update -qq' ]]; then
  printf 'update\n' >> "$MIRROR_TEST_LOG"
  exit "$MIRROR_TEST_UPDATE_STATUS"
fi
printf 'install\n' >> "$MIRROR_TEST_LOG"
`, { mode: 0o755 })
    const value = fixture()
    const options = {
      ...value.options,
      run: (command, args) => {
        for (const [index, file] of lists.entries())
          writeFileSync(file, value.writes[index][1])
        return spawnSync(command, [...args.slice(0, -lists.length), ...lists], {
          encoding: 'utf8',
          env: {
            PATH: `${directory}:${process.env.PATH}`,
            MIRROR_TEST_LOG: log,
            MIRROR_TEST_UNAVAILABLE: `|${unavailable.join('|')}|`,
            MIRROR_TEST_UPDATE_STATUS: `${updateStatus}`,
          },
        })
      },
    }
    if (updateStatus === 0)
      prepareBrowserBuildDependencies(options)
    else
      expect(() => prepareBrowserBuildDependencies(options)).toThrow('CI_BROWSER_PACKAGES_FAILED')
    return {
      activity: readFileSync(log, 'utf8').trimEnd().split('\n'),
      priorities: lists.map(file => readFileSync(file, 'utf8').split('\n')[0]),
    }
  }
  finally {
    rmSync(directory, { recursive: true, force: true })
  }
}

function fixture({ status = 0, os = 'ID=ubuntu\nVERSION_ID="24.04"\n', input = sources } = {}) {
  const writes = []
  const calls = []
  return {
    writes,
    calls,
    options: {
      read: name => name === '/etc/os-release' ? os : input,
      write: (...args) => writes.push(args),
      run: (...args) => {
        calls.push(args)
        return { status }
      },
    },
  }
}

describe('browser Ubuntu dependency bootstrap', () => {
  it('changes only the known Ubuntu transport endpoints and keeps authenticated pockets intact', () => {
    expect(browserUbuntuSources(sources)).toBe(mirrorSources)
    expect(browserUbuntuSources(mirrorSources)).toBe(mirrorSources)
    expect(browserUbuntuSources(sources.replace('http://azure.archive', 'https://archive'))).toBe(mirrorSources)
  })

  it.each([
    ['unknown host', sources.replace('azure.archive.ubuntu.com', 'mirror.example.test')],
    ['HTTP credentials', sources.replace('azure.archive.ubuntu.com', 'user:pass@azure.archive.ubuntu.com')],
    ['extra URL', sources.replace('http://azure.archive.ubuntu.com/ubuntu/', 'http://azure.archive.ubuntu.com/ubuntu/ https://mirror.example.test/ubuntu/')],
    ['continued URL', sources.replace('http://azure.archive.ubuntu.com/ubuntu/', 'http://azure.archive.ubuntu.com/ubuntu/\n https://mirror.example.test/ubuntu/')],
    ['continued URL after comment', sources.replace('http://azure.archive.ubuntu.com/ubuntu/', 'http://azure.archive.ubuntu.com/ubuntu/\n# mirror comment\n https://mirror.example.test/ubuntu/')],
    ['duplicate pocket', `${sources}\nURIs: https://archive.ubuntu.com/ubuntu/\n`],
    ['unknown lowercase field', `${sources}\nuris: https://mirror.example.test/ubuntu/\n`],
    ['missing security source', sources.slice(0, sources.indexOf('\n\n'))],
    ['different path', sources.replace('/ubuntu/', '/other/')],
    ['arbitrary mirror list', mirrorSources.replace('mirror+file:/etc/apt/cairn-browser-archive.mirrors', 'mirror+file:/tmp/untrusted.mirrors')],
  ])('refuses %s before any source write or package execution', (_name, input) => {
    const value = fixture({ input })
    expect(() => prepareBrowserBuildDependencies(value.options)).toThrow('CI_BROWSER_PACKAGES_UNSUPPORTED_SOURCES')
    expect(value.writes).toEqual([])
    expect(value.calls).toEqual([])
  })

  it.each([
    ['pinned image sources', sources],
    ['previously configured sources', mirrorSources],
  ])('writes both fixed mirror lists before one bounded APT run with %s', (_name, input) => {
    const value = fixture({ input })
    prepareBrowserBuildDependencies({
      ...value.options,
      run: (...args) => {
        expect(value.writes).toEqual([
          ['/etc/apt/cairn-browser-archive.mirrors', 'https://archive.ubuntu.com/ubuntu/\tpriority:1\nhttps://azure.archive.ubuntu.com/ubuntu/\tpriority:2\n'],
          ['/etc/apt/cairn-browser-security.mirrors', 'https://security.ubuntu.com/ubuntu/\tpriority:1\nhttps://azure.archive.ubuntu.com/ubuntu/\tpriority:2\n'],
          ['/etc/apt/sources.list.d/ubuntu.sources', mirrorSources],
        ])
        return value.options.run(...args)
      },
    })
    expect(value.calls).toHaveLength(1)
    const [command, args, options] = value.calls[0]
    expect(command).toBe('timeout')
    expect(args.slice(0, 6)).toEqual(['--signal=TERM', '--kill-after=5s', '180s', 'bash', '-euc', expect.any(String)])
    expect(args[5]).toContain('APT::Update::Error-Mode=any update -qq')
    expect(args[5]).toContain('install -y --no-install-recommends build-essential curl libclang-dev libssl-dev pkg-config')
    expect(args[5]).toContain('Acquire::Retries=0')
    expect(args[5]).not.toContain('allow-unauthenticated')
    expect(options).toEqual({ stdio: 'inherit' })
  })

  it('does not run APT after a mirror list write failure', () => {
    const value = fixture()
    const error = new Error('read-only filesystem')
    expect(() => prepareBrowserBuildDependencies({
      ...value.options,
      write: () => { throw error },
    })).toThrow(error)
    expect(value.calls).toEqual([])
  })

  it('keeps the canonical routes when their signed index downloads respond', () => {
    const result = runMirrorSelection()
    expect(result.activity).toEqual([...indexURLs(archiveHost, archiveSuites), ...indexURLs(securityHost, securitySuites), 'update', 'install'])
    expect(result.priorities).toEqual([`https://${archiveHost}/ubuntu/\tpriority:1`, `https://${securityHost}/ubuntu/\tpriority:1`])
  })

  it('promotes Azure for the canonical archive group after a single index stalls', () => {
    const result = runMirrorSelection({ unavailable: indexURLs(archiveHost, ['noble-backports']) })
    expect(result.activity).toEqual([
      ...indexURLs(archiveHost, archiveSuites),
      ...indexURLs(azureHost, archiveSuites),
      ...indexURLs(securityHost, securitySuites),
      'update',
      'install',
    ])
    expect(result.priorities).toEqual([`https://${azureHost}/ubuntu/\tpriority:1`, `https://${securityHost}/ubuntu/\tpriority:1`])
  })

  it('keeps fallback choices available and refuses installation when strict APT update fails', () => {
    const archive = indexURLs(archiveHost, ['noble'])
    const security = indexURLs(securityHost, securitySuites)
    const result = runMirrorSelection({ unavailable: [...archive, ...security, ...indexURLs(azureHost, ['noble'])], updateStatus: 100 })
    expect(result.activity).toEqual([...archive, ...indexURLs(azureHost, ['noble']), ...security, ...indexURLs(azureHost, securitySuites), 'update'])
    expect(result.priorities).toEqual([`https://${archiveHost}/ubuntu/\tpriority:1`, `https://${azureHost}/ubuntu/\tpriority:1`])
  })

  it.each([1, 100, 124, 137, null])('does not turn apt or supervisor status %s into success', (status) => {
    const value = fixture({ status })
    expect(() => prepareBrowserBuildDependencies(value.options)).toThrow(status === 124 || status === 137 ? 'CI_BROWSER_PACKAGES_TIMEOUT' : 'CI_BROWSER_PACKAGES_FAILED')
  })

  it.each([0, -1, Number.NaN, 181])('refuses invalid or extended diagnostic budget %s', (timeoutSeconds) => {
    const value = fixture()
    expect(() => prepareBrowserBuildDependencies({ ...value.options, timeoutSeconds })).toThrow('CI_BROWSER_PACKAGES_INVALID_BUDGET')
    expect(value.writes).toEqual([])
    expect(value.calls).toEqual([])
  })

  it('refuses another operating system before changing its package sources', () => {
    const value = fixture({ os: 'ID=arch\n' })
    expect(() => prepareBrowserBuildDependencies(value.options)).toThrow('CI_BROWSER_PACKAGES_UNSUPPORTED_HOST')
    expect(value.writes).toEqual([])
    expect(value.calls).toEqual([])
  })
})
