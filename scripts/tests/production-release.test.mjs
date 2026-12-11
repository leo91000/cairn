import { Buffer } from 'node:buffer'
import {
  describe,
  expect,
  it,
  vi,
} from 'vitest'
import { verifyInstallation } from '../release/production-release.mjs'

const image = `ghcr.io/owner/cairn@sha256:${'b'.repeat(64)}`
const now = 1000000

describe('production release', () => {
  it('waits through an updater replacement and requires the manager, runner, and execution health', async () => {
    const ssh = vi.fn().mockResolvedValueOnce(Buffer.from('{"ready":false}')).mockResolvedValueOnce(Buffer.from('{"ready":true,"manager":true,"runner":true,"health":true}'))
    const sleep = vi.fn()
    expect(await verifyInstallation({ installationImage: image }, { ssh, sleep, now: () => now })).toMatchObject({ ready: true })
    expect(sleep).toHaveBeenCalledOnce()
  })

  it('does not accept an unhealthy or mismatched installation after replacement', async () => {
    for (const missing of ['ready', 'manager', 'runner', 'health']) {
      let clock = 0
      const result = {
        ready: true,
        manager: true,
        runner: true,
        health: true,
        [missing]: false,
      }
      await expect(verifyInstallation({ installationImage: image }, {
        ssh: vi.fn().mockResolvedValue(Buffer.from(JSON.stringify(result))),
        sleep: vi.fn(),
        now: () => clock++,
        timeoutMs: 2,
      })).rejects.toThrow('did not become healthy')
    }
  })
})
