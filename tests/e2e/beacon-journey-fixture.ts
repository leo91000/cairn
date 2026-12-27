import type { Page } from '@playwright/test'
import type { ChildProcess } from 'node:child_process'
import type { Server } from 'node:http'
import { spawn } from 'node:child_process'
import { once } from 'node:events'
import { mkdtemp, rm } from 'node:fs/promises'
import { createServer } from 'node:http'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import process from 'node:process'
import { expect } from '@playwright/test'
import { spawnBeacon, waitForBeaconHealth } from './beacon-relay-fixture'

export async function closeBeaconJourney(children: ChildProcess[], mail: Server, root: string) {
  await Promise.all(children.map(async (child) => {
    if (child.pid === undefined || child.exitCode !== null || child.signalCode !== null)
      return
    const exited = once(child, 'exit')
    child.kill('SIGTERM')
    await exited
  }))
  await new Promise<void>(resolve => mail.close(() => resolve()))
  await rm(root, { recursive: true, force: true })
}

export async function beaconJourneyFixture(url: string, prefix: string) {
  const children: ChildProcess[] = []
  const messages: Array<{ to: string[], text: string }> = []
  const mail = createServer(async (request, response) => {
    let body = ''
    for await (const chunk of request)
      body += chunk
    messages.push(JSON.parse(body))
    response.writeHead(200, { 'content-type': 'application/json' }).end('{}')
  })
  const root = await mkdtemp(join(tmpdir(), prefix))
  try {
    mail.listen(0, '127.0.0.1')
    await once(mail, 'listening')
  }
  catch (error) {
    await rm(root, { recursive: true, force: true })
    throw error
  }

  let beacon: ReturnType<typeof spawnBeacon>

  async function startBeacon(env: NodeJS.ProcessEnv) {
    beacon = spawnBeacon({
      CAIRN_BEACON_ORIGIN: url,
      CAIRN_BEACON_LISTEN: `127.0.0.1:${new URL(url).port}`,
      CAIRN_BEACON_EMAIL_ENDPOINT: `http://127.0.0.1:${(mail.address() as { port: number }).port}/emails`,
      CAIRN_BEACON_EMAIL_KEY: 'fixture-only',
      CAIRN_BEACON_EMAIL_FROM: 'cairn@example.test',
      ...env,
    })
    children.push(beacon)
    await waitForBeaconHealth(url, beacon, 30000)
  }

  const diagnostics: string[] = []

  async function startInstallation(page: Page, env: NodeJS.ProcessEnv, expectedCount: number) {
    const child = spawn('target/debug/cairn', [], {
      env: { ...process.env, ...env },
      stdio: ['ignore', 'pipe', 'pipe'],
    })
    children.push(child)
    child.stdout.on('data', chunk => diagnostics.push(String(chunk)))
    child.stderr.on('data', chunk => diagnostics.push(String(chunk)))
    await expect.poll(async () => {
      if (child.exitCode !== null)
        throw new Error(`Installation exited: ${child.exitCode}`)
      return (await (await page.request.get(`${url}/api/account/session`)).json()).installations.length
    }, { timeout: 30000 }).toBe(expectedCount).catch((cause) => {
      throw new Error(`${cause.message}\n${beacon.diagnostics().output}\n${diagnostics.join('')}`)
    })
  }

  async function signIn(target: Page, email: string) {
    await target.goto(url)
    await target.getByLabel('Email address').fill(email)
    await target.getByRole('button', { name: 'Send code', exact: true }).click()
    const codePattern = /\b\d{8}\b/
    const findCode = () => {
      const delivery = messages.findLast(message => message.to.includes(email) && codePattern.test(message.text))
      return delivery?.text.match(codePattern)?.[0]
    }

    await expect.poll(findCode).toBeTruthy()
    await target.getByLabel('Email code').fill(findCode()!)
    await target.getByRole('button', { name: 'Sign in', exact: true }).click()
  }

  return {
    root,
    messages,
    startBeacon,
    startInstallation,
    signIn,
    close: () => closeBeaconJourney(children, mail, root),
  }
}
