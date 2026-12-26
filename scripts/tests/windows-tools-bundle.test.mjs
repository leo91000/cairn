import { Buffer } from 'node:buffer'
import { execFileSync } from 'node:child_process'
import {
  mkdir,
  mkdtemp,
  rm,
  writeFile,
} from 'node:fs/promises'
import os from 'node:os'
import path from 'node:path'
import { afterEach, expect, it } from 'vitest'
import {
  assertWindowsExecutable,
  checksum,
  createWindowsToolsArchive,
  gitFile,
} from '../../deploy/nodes/bundle-windows-tools.mjs'

const roots = []

afterEach(async () => {
  for (const root of roots.splice(0))
    await rm(root, { recursive: true, force: true })
})

function executable(machine) {
  const bytes = Buffer.alloc(128)
  bytes.writeUInt16LE(0x5A4D, 0)
  bytes.writeUInt32LE(64, 60)
  bytes.writeUInt32LE(0x4550, 64)
  bytes.writeUInt16LE(machine, 68)
  return bytes
}

it('accepts only x86-64 Windows executables', () => {
  expect(() => assertWindowsExecutable('node.exe', executable(0x8664))).not.toThrow()
  for (const bytes of [executable(0x014C), executable(0xAA64), Buffer.from('MZ'), Buffer.alloc(0), Buffer.from('#!/bin/sh\n')])
    expect(() => assertWindowsExecutable('node.exe', bytes)).toThrow('Not an x86-64 Windows executable')
})

it('requires a published checksum for the exact file', () => {
  const digest = 'a'.repeat(64)
  expect(checksum(`${digest}  tool.zip\n`, 'tool.zip')).toBe(digest)
  expect(() => checksum(`${digest}  other-tool.zip\n`, 'tool.zip')).toThrow('No published checksum')
  expect(() => checksum('truncated  tool.zip\n', 'tool.zip')).toThrow('No published checksum')
})

it('keeps Git usable while leaving out its dialogs and documentation', () => {
  for (const name of ['cmd/git.exe', 'bin/bash.exe', 'usr/bin/msys-2.0.dll', 'mingw64/bin/git-lfs.exe', 'usr/share/terminfo/78/xterm'])
    expect(gitFile(name), name).toBe(true)
  for (const name of ['mingw64/bin/git-credential-manager.exe', 'mingw64/share/doc/git-doc/git.html', 'usr/share/man/man1/a.1', 'dev/shm/a'])
    expect(gitFile(name), name).toBe(false)
})

it('lists every archived file and no directory', async () => {
  const root = await mkdtemp(path.join(os.tmpdir(), 'cairn-windows-tools-'))
  roots.push(root)
  const target = path.join(root, 'bundle')
  await mkdir(path.join(target, 'bin'), { recursive: true })
  await writeFile(path.join(target, 'bin/node.exe'), 'node')
  const archive = path.join(root, 'tools.zip')
  expect(await createWindowsToolsArchive(target, archive)).toMatchObject({ files: 1 })

  const names = execFileSync('unzip', ['-Z1', archive], { encoding: 'utf8' }).trim().split('\n')
  expect(names.sort()).toEqual(['bin/node.exe', 'manifest.json'])
  const manifest = JSON.parse(execFileSync('unzip', ['-p', archive, 'manifest.json'], { encoding: 'utf8' }))
  expect(manifest).toMatchObject({ version: 1, os: 'windows', arch: 'x86_64' })
  expect(manifest.files).toEqual([{ path: 'bin/node.exe', size: 4, sha256: expect.stringMatching(/^[0-9a-f]{64}$/) }])
})
