import { Buffer } from 'node:buffer'
import { mkdtemp, rm, writeFile } from 'node:fs/promises'
import os from 'node:os'
import path from 'node:path'
import { expect, it } from 'vitest'
import { reserveUniquePath, sanitizeFileName, validateUploadPaths } from '../../deploy/browser/lib/files.mjs'
import { createHandler } from '../../deploy/browser/mcp-server.mjs'

it('keeps multibyte downloads and their duplicates within the filesystem byte limit', async () => {
  const dir = await mkdtemp(path.join(os.tmpdir(), 'cairn-names-'))
  try {
    const name = sanitizeFileName(`${'名'.repeat(90)}.pdf`)
    expect(name).toMatch(/^名+\.pdf$/)
    expect(path.basename(await reserveUniquePath(dir, name))).toBe(name)
    expect(path.basename(await reserveUniquePath(dir, name))).toBe(name.replace('.pdf', ' (1).pdf'))

    const inline = sanitizeFileName('📄'.repeat(90))
    expect(inline.isWellFormed()).toBe(true)
    expect(Buffer.byteLength(`${inline}-12345678.pdf`)).toBeLessThanOrEqual(255)

    const upload = '名'.repeat(85)
    await writeFile(path.join(dir, upload), 'content')
    const [file] = await validateUploadPaths([upload], { cwd: dir })
    expect(file.fileName).toBe(upload)
  }
  finally {
    await rm(dir, { recursive: true, force: true })
  }
})

it('ignores primitive JSON messages without interrupting browser RPC dispatch', async () => {
  const handler = createHandler({})
  for (const value of [true, 1, 'text', null])
    expect(await handler.dispatch(value)).toBeNull()
  expect(await handler.dispatch({ id: 1 })).toMatchObject({ id: 1, error: { code: -32600 } })
  expect(await handler.dispatch({ jsonrpc: '2.0', id: 2, method: 'ping' })).toEqual({ jsonrpc: '2.0', id: 2, result: {} })
})
