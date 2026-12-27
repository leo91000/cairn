import { Buffer } from 'node:buffer'
import {
  mkdir,
  mkdtemp,
  readFile,
  rm,
  writeFile,
} from 'node:fs/promises'
import os from 'node:os'
import path from 'node:path'
import { afterEach, expect, it } from 'vitest'
import {
  assertMacExecutable,
  findFile,
  listedDigest,
  macosPlatform,
} from '../../deploy/nodes/bundle-macos.mjs'
import { createNativeBrowserArchive } from '../../deploy/nodes/bundle-native-browser.mjs'
import { antigravityRelease, engines } from '../release/cli-updates.mjs'

const roots = []

afterEach(async () => {
  for (const root of roots.splice(0))
    await rm(root, { recursive: true, force: true })
})

async function temporaryRoot() {
  const root = await mkdtemp(path.join(os.tmpdir(), 'cairn-macos-bundle-'))
  roots.push(root)
  return root
}

it('accepts only Apple silicon executables', () => {
  const executable = Buffer.from([0xCF, 0xFA, 0xED, 0xFE, 0x0C, 0, 0, 1, 0, 0])
  expect(() => assertMacExecutable('codex', executable)).not.toThrow()
  const intel = Buffer.from(executable)
  intel[4] = 0x07
  expect(() => assertMacExecutable('codex', intel)).toThrow('Not an Apple silicon executable: codex')
  expect(() => assertMacExecutable('codex', Buffer.from('\x7FELF'))).toThrow('Not an Apple silicon executable')
})

it('requires exactly one matching archive in a digest listing', () => {
  const digest = 'a'.repeat(64)
  const listing = `${digest}  gh_1.2.3_macOS_arm64.zip\n${'b'.repeat(64)}  gh_1.2.3_macOS_amd64.zip\n`
  expect(listedDigest(listing, name => name.endsWith('arm64.zip'))).toEqual({ digest, name: 'gh_1.2.3_macOS_arm64.zip' })
  expect(() => listedDigest(listing, name => name.endsWith('.zip'))).toThrow('exactly one')
  expect(() => listedDigest(listing, () => false)).toThrow('exactly one')
})

it('refuses an ambiguous engine package', async () => {
  const root = await temporaryRoot()
  await mkdir(path.join(root, 'package/bin'), { recursive: true })
  await writeFile(path.join(root, 'package/bin/claude'), '')
  expect(await findFile(root, 'claude')).toBe(path.join(root, 'package/bin/claude'))
  await writeFile(path.join(root, 'claude'), '')
  await expect(findFile(root, 'claude')).rejects.toThrow('found 2')
})

it('takes only the official Mac archive of Antigravity', async () => {
  const engine = { ...engines.antigravity, ...engines.antigravity.macos }
  const release = archive => ({
    version: '1.5.14',
    url: `https://storage.googleapis.com/antigravity-public/antigravity-cli/1.5.14-5302690847260672/${archive}`,
    sha512: 'a'.repeat(128),
  })
  const requested = []
  const mac = release('darwin-arm/cli_mac_arm64.tar.gz')
  const request = async (url) => {
    requested.push(url)
    return mac
  }

  expect(await antigravityRelease(engine, { request })).toMatchObject({ version: '1.5.14', url: mac.url })
  expect(requested).toEqual([engines.antigravity.macos.manifest])
  await expect(antigravityRelease(engine, { request: async () => release('linux-x64/cli_linux_x64.tar.gz') })).rejects.toThrow('darwin-arm')
})

it('ships the browser driver for Macs without Chrome', async () => {
  const root = await temporaryRoot()
  const source = path.join(root, 'source')
  await mkdir(source)
  await writeFile(path.join(source, 'mcp-server.mjs'), '// driver\n')
  await expect(createNativeBrowserArchive(source, path.join(root, 'linux'), '1.66.1')).rejects.toThrow('missing Google Chrome')
  await createNativeBrowserArchive(source, path.join(root, 'macos'), '1.66.1', macosPlatform)
  const manifest = JSON.parse(await readFile(path.join(root, 'macos/manifest.json'), 'utf8'))
  expect(manifest).toMatchObject({ os: 'macos', arch: 'arm64', files: [{ path: 'mcp-server.mjs' }] })
})
