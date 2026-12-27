import { Buffer } from 'node:buffer'
import { createServer } from 'node:http'
import { Readable } from 'node:stream'
import { expect, it, vi } from 'vitest'

vi.mock('node:http', () => ({ createServer: vi.fn(() => ({ listen: vi.fn() })) }))

it('preserves UTF-8 invitation text split across request chunks', async () => {
  await import('../../deploy/beacon/dev-mail.mjs')
  const [[handle]] = createServer.mock.calls
  const message = { text: 'You’re invited to 山' }
  const bytes = Buffer.from(JSON.stringify(message))
  const request = Readable.from(Array.from(bytes, byte => Buffer.from([byte])))
  request.method = 'POST'
  request.url = '/emails'
  const response = { writeHead: vi.fn().mockReturnThis(), end: vi.fn() }

  await handle(request, response)
  await handle({ method: 'GET' }, response)
  expect(JSON.parse(response.end.mock.lastCall[0])).toEqual([message])
})
