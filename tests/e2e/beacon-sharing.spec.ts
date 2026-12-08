import type { Page } from '@playwright/test'
import type { ChildProcess } from 'node:child_process'
import { spawn } from 'node:child_process'
import { randomUUID } from 'node:crypto'
import { once } from 'node:events'
import {
  mkdir,
  mkdtemp,
  rm,
  writeFile,
} from 'node:fs/promises'
import { createServer } from 'node:http'
import { tmpdir } from 'node:os'
import { join, resolve } from 'node:path'
import process from 'node:process'
import { expect, test } from '@playwright/test'
import { executeBeaconSql, expireAccountProof } from './beacon-relay-fixture'
import { openChatDetails } from './fixtures'
import { NativeFixture } from './native-fixture'
import { openSettings } from './navigation'
import { scheduleDefinition } from './schedule-fixture'

test('owner shares an installation and member works without management controls', async ({ page, browser }) => {
  test.setTimeout(120000)
  const root = await mkdtemp(join(tmpdir(), 'cairn-sharing-'))
  const children: ChildProcess[] = []
  const diagnostics: string[] = []
  const messages: Array<{ to: string[], text: string }> = []
  const mail = createServer(async (request, response) => {
    let body = ''
    for await (const chunk of request)
      body += chunk
    const message = JSON.parse(body)
    messages.push(message)
    response.writeHead(200, { 'content-type': 'application/json' }).end('{}')
  })
  mail.listen(0, '127.0.0.1')
  await once(mail, 'listening')
  // Each account journey keeps its real limiter without consuming another
  // journey's delivery budget when projects run concurrently.
  const database = new URL(process.env.CAIRN_BEACON_TEST_DATABASE_URL!)
  const schema = `sharing_${randomUUID().replaceAll('-', '')}`
  executeBeaconSql(database, `CREATE SCHEMA ${schema}`)
  const isolatedDatabase = new URL(database)
  isolatedDatabase.searchParams.set('options', `-c search_path=${schema}`)
  const url = 'http://localhost:4397'
  let seed: NativeFixture | undefined
  const ownerEmail = `owner-${Date.now()}@example.test`
  const memberEmail = `member-${Date.now()}@example.test`
  const memberContext = await browser.newContext()
  const member = await memberContext.newPage()
  const forbidden: string[] = []
  member.on('response', (response) => {
    if (response.status() === 403 && response.url().includes('/api/installations/'))
      forbidden.push(response.url())
  })

  function start(binary: string, env: NodeJS.ProcessEnv) {
    const child = spawn(binary, [], { env: { ...process.env, ...env }, stdio: ['ignore', 'pipe', 'pipe'] })
    child.stdout!.on('data', chunk => diagnostics.push(String(chunk)))
    child.stderr!.on('data', chunk => diagnostics.push(String(chunk)))
    children.push(child)
    return child
  }

  async function signIn(target: Page, email: string) {
    await target.goto(url)
    await target.getByLabel('Email address').fill(email)
    await target.getByRole('button', { name: 'Send code', exact: true }).click()
    await expect.poll(() => messages.findLast(message => message.to.includes(email) && /\b\d{8}\b/.test(message.text))?.text).toBeTruthy()
    const message = messages.findLast(message => message.to.includes(email) && /\b\d{8}\b/.test(message.text))!
    await target.getByLabel('Email code').fill(message.text.match(/\b\d{8}\b/)![0])
    await target.getByRole('button', { name: 'Sign in', exact: true }).click()
  }

  const beacon = start('target/debug/cairn-beacon', {
    CAIRN_BEACON_DATABASE_URL: isolatedDatabase.toString(),
    CAIRN_BEACON_ORIGIN: url,
    CAIRN_BEACON_LISTEN: '127.0.0.1:4397',
    CAIRN_BEACON_EMAIL_ENDPOINT: `http://127.0.0.1:${(mail.address() as { port: number }).port}/emails`,
    CAIRN_BEACON_EMAIL_KEY: 'fixture-only',
    CAIRN_BEACON_EMAIL_FROM: 'cairn@example.test',
  })
  try {
    await expect.poll(() => {
      if (beacon.exitCode !== null)
        throw new Error(diagnostics.join('') || `Beacon exited: ${beacon.exitCode}`)
      return fetch(`${url}/health`).then(response => response.ok).catch(() => false)
    }, { timeout: 30000 }).toBe(true)
    await signIn(page, ownerEmail)
    await expect(page.getByRole('heading', { name: 'No installations yet' })).toBeVisible()
    await page.getByRole('button', { name: 'Add an installation', exact: true }).click()
    const code = await page.getByLabel('Installation claim code').inputValue()
    const codexHome = join(root, 'home', '.codex')
    await Promise.all([mkdir(join(root, 'data')), mkdir(codexHome, { recursive: true })])
    await writeFile(join(codexHome, 'auth.json'), JSON.stringify({
      tokens: { access_token: 'synthetic-browser-access', refresh_token: 'synthetic-browser-refresh', account_id: 'fixture' },
    }), { mode: 0o600 })
    seed = new NativeFixture({
      dataDir: join(root, 'data'),
      home: join(root, 'home'),
      workspaceRoots: [root],
      workerEnabled: false,
      logger: false,
    })
    const installation = start('target/debug/cairn', {
      DATA_DIR: join(root, 'data'),
      AGENT_HOME: join(root, 'home'),
      WORKSPACE_ROOTS: root,
      WORKER_ENABLED: 'true',
      CODEX_BIN: resolve('tests/fixtures/codex.mjs'),
      NODE_ENV: 'test',
      PORT: '0',
      CAIRN_BEACON_ORIGIN: url,
      CAIRN_INSTALLATION_CLAIM_CODE: code,
      CAIRN_INSTALLATION_NAME: 'Shared home',
    })
    await expect.poll(async () => {
      if (installation.exitCode !== null)
        throw new Error(diagnostics.join('') || `Installation exited: ${installation.exitCode}`)
      return (await (await page.request.get(`${url}/api/account/session`)).json()).installations.length
    }, { timeout: 30000 }).toBe(1).catch((cause) => {
      throw new Error(`${cause.message}\n${diagnostics.join('')}`)
    })
    await page.getByRole('button', { name: 'Refresh installations', exact: true }).click()
    await expect(page).toHaveURL(/\/installations\/[^/]+\/$/)
    await openSettings(page, 'Installation')
    await page.getByRole('button', { name: 'Share installation', exact: true }).click()
    await expect(page.getByText('Members use your coding-agent accounts and secrets.', { exact: true })).toBeVisible()
    expireAccountProof(isolatedDatabase, ownerEmail)
    await page.getByLabel('Invite by email', { exact: true }).fill(memberEmail)
    await page.getByRole('button', { name: 'Send invitation', exact: true }).click()
    await expect(page.getByRole('alert')).toContainText('Confirm your identity')
    await expect(page.getByRole('button', { name: 'Confirm identity', exact: true })).toBeVisible()
    await page.getByRole('button', { name: 'Confirm identity', exact: true }).click()
    await expect(page.getByRole('heading', { name: 'Confirm identity', exact: true })).toBeVisible()
    const emailsBeforeConfirmation = messages.length
    await page.getByRole('button', { name: 'Send confirmation code', exact: true }).click()
    await expect.poll(() => messages.slice(emailsBeforeConfirmation).find(message => message.to.includes(ownerEmail) && /\b\d{8}\b/.test(message.text))?.text).toBeTruthy()
    const confirmation = messages.slice(emailsBeforeConfirmation).find(message => message.to.includes(ownerEmail) && /\b\d{8}\b/.test(message.text))!
    await page.getByLabel('Confirmation code').fill(confirmation.text.match(/\b\d{8}\b/)![0])
    await page.getByRole('button', { name: 'Verify confirmation code', exact: true }).click()
    await expect(page.getByLabel('Invite by email', { exact: true })).toHaveValue(memberEmail)
    expect(messages.some(message => message.to.includes(memberEmail))).toBe(false)
    await page.getByRole('button', { name: 'Send invitation', exact: true }).click()
    await expect(page.getByRole('region', { name: 'Installation sharing' }).getByText(memberEmail, { exact: true })).toBeVisible()
    await expect.poll(() => messages.some(message => message.to.includes(memberEmail) && message.text.includes('Shared home'))).toBe(true)
    await signIn(member, memberEmail)
    await expect(member.getByRole('region', { name: 'Pending invitations' }).getByText('Shared home', { exact: true })).toBeVisible()
    await member.getByRole('button', { name: 'Accept invitation', exact: true }).click()
    await expect(member).toHaveURL(/\/installations\/[^/]+\/$/)
    const memberSession = await (await member.request.get(`${url}/api/account/session`)).json()
    const installationUrl = `${url}/installations/${memberSession.installations[0].slug}/`
    await expect(member).toHaveURL(installationUrl)
    const apiRoot = `${url}/api/installations/${memberSession.installations[0].id}/api`
    const { agents } = await (await member.request.get(`${apiRoot}/agents`)).json()
    const commitment = {
      headers: { 'origin': url, 'x-csrf-token': memberSession.csrf },
      data: {
        definition: scheduleDefinition('Member commitment', agents[0].id, 'Shared scheduled work'),
        enabled: true,
      },
    }
    // A new member uses no agent until the owner gives access from the agent page.
    expect((await (await member.request.get(`${apiRoot}/usable-agents`)).json()).agentIds).toEqual([])
    const rejected = await member.request.post(`${apiRoot}/hook-rules`, commitment)
    const refused = await rejected.json()
    expect(rejected.status(), refused.error).toBe(400)
    expect(refused.error).toContain('You don\'t have access to this agent.')
    expect(refused.error).toContain('[/executionAgentId]')
    await member.goto(`${installationUrl}chats`)
    await expect(member.getByRole('note').filter({ hasText: 'No agent available to you yet' })).toBeVisible()
    await expect(member.getByRole('textbox', { name: 'Message', exact: true })).toBeDisabled()
    // Until access loads, the overview claims neither "Only you" nor shared.
    let releaseSharing = () => {}
    const sharingHeld = new Promise<void>(resolve => releaseSharing = resolve)
    const heldRequests: Promise<void>[] = []
    await page.route('**/api/installations/*/sharing', (route) => {
      const continued = sharingHeld.then(() => route.continue())
      heldRequests.push(continued)
      return continued
    })
    await page.goto(`${installationUrl}agents/${agents[0].id}`)
    const peopleCard = page.getByRole('region', { name: 'Who can use it' })
    await expect(peopleCard.getByText('Checking which members can use it', { exact: true })).toBeVisible()
    await expect(peopleCard.getByText('Only you', { exact: true })).toHaveCount(0)
    releaseSharing()
    // Let held requests continue before removing the route that holds them.
    await Promise.all(heldRequests)
    await page.unroute('**/api/installations/*/sharing')
    await expect(peopleCard.getByText('Only you', { exact: true }).first()).toBeVisible()
    // When members cannot be loaded, the overview does not claim the agent is private either.
    await page.route('**/api/installations/*/sharing', route => route.fulfill({ status: 503, json: { error: 'Beacon unavailable' } }))
    await page.reload()
    await expect(peopleCard.getByText('Who can use it could not be loaded', { exact: true })).toBeVisible()
    await expect(peopleCard.getByText('Members cannot start or continue its conversations', { exact: true })).toHaveCount(0)
    await page.unroute('**/api/installations/*/sharing')
    await page.reload()
    await expect(peopleCard.getByText('Only you', { exact: true }).first()).toBeVisible()
    await peopleCard.getByRole('button', { name: /People/ }).click()
    await expect(page.getByRole('heading', { name: 'Who can use it', exact: true })).toBeVisible()
    await expect(page.getByText('The agent acts as a role.', { exact: true })).toBeVisible()
    const people = page.getByRole('list', { name: 'People who can use this agent' })
    await expect(people.getByText(`${ownerEmail} · Owner`, { exact: true })).toBeVisible()
    const access = people.getByRole('switch', { name: `Allow ${memberEmail} to use ${agents[0].name}`, exact: true })
    await expect(access).not.toBeChecked()
    await access.check()
    await expect(people.getByText('Can use this agent', { exact: true })).toBeVisible()
    await page.screenshot({ path: test.info().outputPath('agent-people-owner.png'), animations: 'disabled' })
    await page.reload()
    await expect(page.getByRole('list', { name: 'People who can use this agent' }).getByRole('switch', { name: `Allow ${memberEmail} to use ${agents[0].name}`, exact: true })).toBeChecked()
    expect((await (await member.request.get(`${apiRoot}/usable-agents`)).json()).agentIds).toEqual([agents[0].id])
    const taskResponse = await member.request.post(`${apiRoot}/hook-rules`, commitment)
    expect(taskResponse.status()).toBe(200)
    const task = await taskResponse.json()
    expect(task.creatorAccountId).toBe(memberSession.account.id)
    const ownerSession = await (await page.request.get(`${url}/api/account/session`)).json()
    const privateAgent = seed!.agent({ name: 'Private delegated agent' })
    const requestingResponse = await page.request.post(`${apiRoot}/chats`, {
      headers: { 'origin': url, 'x-csrf-token': ownerSession.csrf },
      data: { agentId: agents[0].id },
    })
    expect(requestingResponse.ok()).toBe(true)
    const requesting = await requestingResponse.json()
    const runCreatedAt = Date.now()
    const requestingRunId = randomUUID()
    seed!.store.addRun({
      id: requestingRunId,
      taskId: requesting.id,
      status: 'succeeded',
      createdAt: runCreatedAt,
      startedAt: runCreatedAt - 1000,
      finishedAt: runCreatedAt,
      snapshot: {
        agent: { id: agents[0].id },
        task: {
          id: requesting.id,
          name: 'Conversation demandeuse',
          prompt: 'Lancer une vérification déléguée.',
          agentId: agents[0].id,
        },
      },
    })
    seed!.store.put('chats', {
      id: requesting.id,
      runId: requestingRunId,
      status: 'succeeded',
      finishedAt: runCreatedAt,
    })
    const delegatedResponse = await page.request.post(`${apiRoot}/chats`, {
      headers: { 'origin': url, 'x-csrf-token': ownerSession.csrf },
      data: { agentId: privateAgent.id },
    })
    expect(delegatedResponse.ok()).toBe(true)
    const delegated = await delegatedResponse.json()
    const cleanupRunId = randomUUID()
    const worktrees = [
      { projectId: randomUUID(), path: '/fixture/private-worktree/first', kind: 'worktree' },
      { projectId: randomUUID(), path: '/fixture/private-worktree/second', kind: 'worktree' },
    ]
    seed!.store.addRun({
      id: cleanupRunId,
      taskId: delegated.id,
      status: 'failed',
      createdAt: runCreatedAt,
      startedAt: runCreatedAt - 1000,
      finishedAt: runCreatedAt,
      workspace: '/fixture/private-worktree',
      workspaces: worktrees,
      snapshot: {
        agent: { id: privateAgent.id },
        task: {
          id: delegated.id,
          name: 'Private delegated work',
          prompt: 'Review the private workspace.',
          agentId: privateAgent.id,
        },
      },
    })
    seed!.store.put('chats', {
      id: delegated.id,
      requestedBy: { runId: requestingRunId, chatId: requesting.id, requestId: null },
      runId: cleanupRunId,
      status: 'failed',
      finishedAt: runCreatedAt,
    })
    await member.goto(`${installationUrl}runs/${cleanupRunId}`)
    await expect(member).toHaveURL(new RegExp(`/runs/${cleanupRunId}$`))
    await expect(member.getByRole('heading', { name: 'Private delegated work', exact: true })).toBeVisible()
    await member.getByRole('button', { name: 'Run details', exact: true }).click()
    await expect(member.getByRole('heading', { name: 'Original instructions', exact: true })).toBeVisible()
    await expect(member.getByRole('button', { name: 'Clean up worktree', exact: true })).toHaveCount(0)
    await page.goto(`${installationUrl}runs/${cleanupRunId}`)
    await page.getByRole('button', { name: 'Run details', exact: true }).click()
    await expect(page.getByRole('button', { name: 'Clean up worktree', exact: true })).toBeVisible()
    const copy = { projectId: randomUUID(), path: '/fixture/copy', kind: 'copy' }
    const clone = { projectId: randomUUID(), path: '/fixture/clone', kind: 'clone' }
    const direct = { projectId: randomUUID(), path: '/fixture/direct', kind: 'direct' }
    for (const workspaces of [[direct], [copy], [clone], [...worktrees, clone], [...worktrees, copy]]) {
      seed!.store.updateRun(cleanupRunId, { workspaces })
      await page.reload()
      await page.getByRole('button', { name: 'Run details', exact: true }).click()
      await expect(page.getByRole('heading', { name: 'Original instructions', exact: true })).toBeVisible()
      await expect(page.getByRole('button', { name: 'Clean up worktree', exact: true })).toHaveCount(0)
    }

    const mixedCleanup = await page.request.post(`${apiRoot}/runs/${cleanupRunId}/cleanup`, {
      headers: { 'origin': url, 'x-csrf-token': ownerSession.csrf },
      data: { runId: cleanupRunId },
    })
    expect(mixedCleanup.status()).toBe(409)
    expect(await mixedCleanup.json()).toMatchObject({ error: expect.stringContaining('workspace copies') })
    expect(seed!.store.run(cleanupRunId)?.workspace).toBe('/fixture/private-worktree')

    seed!.store.updateRun(cleanupRunId, { workspaces: [clone] })
    const cloneCleanup = await page.request.post(`${apiRoot}/runs/${cleanupRunId}/cleanup`, {
      headers: { 'origin': url, 'x-csrf-token': ownerSession.csrf },
      data: { runId: cleanupRunId },
    })
    expect(cloneCleanup.status()).toBe(409)
    expect(await cloneCleanup.json()).toMatchObject({ error: expect.stringContaining('Git clone') })
    expect(seed!.store.run(cleanupRunId)?.workspaceCleanedAt).toBeNull()

    seed!.store.updateRun(cleanupRunId, {
      workspaces: null,
      snapshot: {
        ...seed!.store.run(cleanupRunId)?.snapshot,
        project: { id: randomUUID(), name: 'Older project' },
      },
    })
    await page.reload()
    await page.getByRole('button', { name: 'Run details', exact: true }).click()
    await expect(page.getByRole('button', { name: 'Clean up worktree', exact: true })).toHaveCount(0)

    const turnId = randomUUID()
    const wakeup = {
      id: randomUUID(),
      messageId: turnId,
      reason: 'Check on the workspace later',
      seconds: 3600,
      createdAt: Date.now(),
      wakeAt: Date.now() + 3_600_000,
    }
    seed!.store.updateRun(cleanupRunId, {
      status: 'succeeded',
      workspaces: worktrees,
      chatExecution: { messageId: turnId, text: 'Review the private workspace.', attachments: [] },
    })
    await page.reload()
    await page.getByRole('button', { name: 'Run details', exact: true }).click()
    await expect(page.getByRole('button', { name: 'Clean up worktree', exact: true })).toBeVisible()

    seed!.store.put('chats', { id: delegated.id, wakeup, paused: true })
    await page.reload()
    await expect(page.getByRole('button', { name: 'Stop run', exact: true })).toBeVisible()
    await expect(page.getByRole('link', { name: 'Open chat', exact: true })).toBeVisible()
    await expect(page.getByRole('status').filter({ hasText: 'Scheduled continuation paused' })).toBeVisible()
    await page.getByRole('button', { name: 'Run details', exact: true }).click()
    await expect(page.getByRole('heading', { name: 'Original instructions', exact: true })).toBeVisible()
    await expect(page.getByRole('button', { name: 'Clean up worktree', exact: true })).toHaveCount(0)
    const waitingCleanup = await page.request.post(`${apiRoot}/runs/${cleanupRunId}/cleanup`, {
      headers: { 'origin': url, 'x-csrf-token': ownerSession.csrf },
      data: { runId: cleanupRunId },
    })
    expect(waitingCleanup.status()).toBe(409)
    expect(await waitingCleanup.json()).toMatchObject({ error: expect.stringContaining('scheduled continuation') })
    expect(seed!.store.get('chats', delegated.id).wakeup.id).toBe(wakeup.id)

    await member.goto(`${installationUrl}rules?rule=${task.id}`)
    await expect(member.getByRole('heading', { name: 'Member commitment' })).toBeVisible()
    await expect(member.getByRole('button', { name: 'Run now' })).toBeVisible()
    const ownerTaskResponse = await page.request.post(`${apiRoot}/hook-rules`, {
      headers: { 'origin': url, 'x-csrf-token': ownerSession.csrf },
      data: {
        definition: scheduleDefinition('Owner commitment', agents[0].id, 'Owner scheduled work'),
        enabled: false,
      },
    })
    expect(ownerTaskResponse.status()).toBe(200)
    const ownerTask = await ownerTaskResponse.json()
    await member.goto(`${installationUrl}rules?rule=${ownerTask.id}`)
    await expect(member.getByRole('heading', { name: 'Owner commitment' })).toBeVisible()
    await expect(member.getByRole('button', { name: 'Edit', exact: true })).toHaveCount(0)
    await expect(member.getByRole('button', { name: 'Enable', exact: true })).toHaveCount(0)
    await expect(member.getByRole('button', { name: 'Duplicate', exact: true })).toBeVisible()
    await member.goto(installationUrl)
    await openSettings(member, 'Installation')
    await expect(member.getByRole('button', { name: 'Rename installation', exact: true })).toHaveCount(0)
    await expect(member.getByRole('button', { name: 'Share installation', exact: true })).toHaveCount(0)
    await member.getByRole('navigation', { name: 'Settings sections' }).getByRole('link', { name: 'Sensitive zone', exact: true }).click()
    await expect(member.getByRole('button', { name: 'Leave installation', exact: true })).toBeVisible()
    await openSettings(member, 'Installation')
    for (const name of ['Integrations', 'Connections', 'Nodes', 'MCPs'])
      await expect(member.getByRole('link', { name, exact: true })).toHaveCount(0)
    await member.getByRole('navigation', { name: 'Settings sections' }).getByRole('link', { name: 'Agents', exact: true }).click()
    await expect(member.getByRole('button', { name: /New agent|Edit Main agent|Delete/ })).toHaveCount(0)
    await expect(member.getByRole('link', { name: /New agent|Edit Main agent/ })).toHaveCount(0)
    await expect(member.getByRole('link', { name: 'Start chat', exact: true }).first()).toBeVisible()
    await member.getByRole('link', { name: 'Projects', exact: true }).first().click()
    await expect(member.getByRole('button', { name: /New project|Add a project/ })).toHaveCount(0)
    await member.getByRole('link', { name: 'Skills', exact: true }).first().click()
    await expect(member.getByRole('button', { name: /New skill|Create your first skill/ })).toHaveCount(0)
    await member.goto(`${installationUrl}settings`)
    await expect(member.getByRole('heading', { name: 'Settings', exact: true })).toBeVisible()
    await member.getByRole('navigation', { name: 'Settings sections' }).getByRole('link', { name: 'Installation', exact: true }).click()
    await member.reload()
    await expect(member).toHaveURL(/\/settings\/installation$/)
    await expect(member.getByRole('heading', { name: 'General', exact: true })).toBeVisible()
    await expect(member.getByRole('heading', { name: 'Worker environment', exact: true })).toHaveCount(0)
    await expect(member.getByRole('button', { name: 'New token', exact: true })).toHaveCount(0)
    await member.getByRole('link', { name: 'Back to Cairn', exact: true }).click()
    await member.getByRole('link', { name: 'New conversation', exact: true }).first().click()
    await member.getByRole('textbox', { name: 'Message', exact: true }).fill('Shared conversation')
    await member.getByRole('button', { name: 'Send', exact: true }).click()
    await expect(member.getByRole('heading', { name: 'Shared conversation', exact: true })).toBeVisible()
    await member.reload()
    await expect(member.getByRole('heading', { name: 'Shared conversation', exact: true })).toBeVisible()
    const conversationUrl = member.url()
    const runResponse = await member.request.post(`${apiRoot}/hook-rules/${task.id}/run`, {
      headers: { 'origin': url, 'x-csrf-token': memberSession.csrf },
      data: { ruleId: task.id },
    })
    expect(runResponse.status()).toBe(200)
    const launched = async () => (await (await member.request.get(`${apiRoot}/chats`)).json())
      .find((chat: any) => chat.originRule?.ruleId === task.id && chat.runId)
    await expect.poll(launched).toBeTruthy()
    const runId = (await launched()).runId
    const report = {
      id: randomUUID(),
      runId,
      messageId: null,
      key: 'shared-report',
      version: 1,
      title: 'Shared report',
      name: 'report.md',
      kind: 'markdown',
      size: 15,
      mediaType: 'text/plain',
      createdAt: Date.now(),
      url: '',
      group: 'Shared report',
      previewStatus: 'none',
      visibility: 'private',
      excerpt: '# Shared report',
    }
    await mkdir(join(root, 'data', 'artifacts'), { recursive: true })
    await writeFile(join(root, 'data', 'artifacts', report.id), '# Shared report')
    seed.store.insertArtifact(report)
    seed.store.event(runId, 'artifact', report.title, report)
    await member.goto(`${installationUrl}runs/${runId}`)
    await member.getByRole('button', { name: 'Open Shared report', exact: true }).click()
    await member.getByRole('button', { name: 'Share file', exact: true }).click()
    const memberSharing = member.getByRole('region', { name: 'File sharing' })
    await expect(memberSharing.getByRole('button', { name: 'Enable public link', exact: true })).toHaveCount(0)
    await expect(memberSharing.getByText('The installation owner controls public links.', { exact: true })).toBeVisible()
    await member.getByRole('button', { name: 'Close viewer', exact: true }).click()
    await page.goto(`${installationUrl}runs/${runId}`)
    await page.getByRole('button', { name: 'Open Shared report', exact: true }).click()
    await page.getByRole('button', { name: 'Share file', exact: true }).click()
    const ownerSharing = page.getByRole('region', { name: 'File sharing' })
    await ownerSharing.getByRole('button', { name: 'Enable public link', exact: true }).click()
    await expect(ownerSharing.getByRole('textbox', { name: 'Public link', exact: true })).toBeVisible()
    const publicUrl = await ownerSharing.getByRole('textbox', { name: 'Public link', exact: true }).inputValue()
    await member.reload()
    await member.getByRole('button', { name: 'Open Shared report', exact: true }).click()
    await member.getByRole('button', { name: 'Share file', exact: true }).click()
    await expect(memberSharing.getByRole('button', { name: 'Copy public link', exact: true })).toBeVisible()
    await expect(memberSharing.getByRole('button', { name: 'Disable public link', exact: true })).toHaveCount(0)
    await member.getByRole('button', { name: 'Close viewer', exact: true }).click()
    await member.goto(conversationUrl)
    expect(forbidden).toEqual([])

    // Without access, the member follows the conversation without directing it.
    await page.goto(`${installationUrl}agents/${agents[0].id}?section=people`)
    await page.getByRole('list', { name: 'People who can use this agent' }).getByRole('switch', { name: `Allow ${memberEmail} to use ${agents[0].name}`, exact: true }).uncheck()
    await expect(page.getByRole('list', { name: 'People who can use this agent' }).getByText('No access', { exact: true })).toBeVisible()
    // Coming back to the open tab shows the removed access without a reload.
    await member.evaluate(() => document.dispatchEvent(new Event('visibilitychange')))
    await expect(member.getByRole('heading', { name: 'Shared conversation', exact: true })).toBeVisible()
    await expect(member.getByRole('note').filter({ hasText: 'You can follow this conversation' })).toBeVisible()
    await expect(member.getByRole('textbox', { name: 'Message', exact: true })).toBeDisabled()
    await member.screenshot({ path: test.info().outputPath('member-read-only.png'), animations: 'disabled' })

    const waiting = {
      id: randomUUID(),
      messageId: null,
      seconds: 60,
      reason: 'Wait for the shared job',
      createdAt: Date.now() - 11 * 60_000,
      wakeAt: Date.now() - 10 * 60_000,
    }
    seed!.store.updateRun(requestingRunId, { status: 'running', finishedAt: null })
    seed!.store.put('chats', { ...seed!.store.get('chats', requesting.id), wakeup: waiting })
    seed!.store.event(requestingRunId, 'chat.sleep', waiting.reason, waiting)
    await member.goto(`${installationUrl}chats/${requesting.id}`)
    const wait = member.locator('.chat-wait')
    await expect(wait).toContainText('The previous turn is blocking the resume')
    await expect(wait.getByRole('button', { name: 'Stop it and resume' })).toHaveCount(0)
    await member.goto(conversationUrl)

    // Renaming stays available to members without permission to direct the agent.
    const { action } = await openChatDetails(member)
    await expect(action('Compact context')).toHaveCount(0)
    await action('Rename conversation').click()
    const rename = member.getByRole('dialog', { name: 'Rename conversation', exact: true })
    await rename.getByRole('textbox', { name: 'Title', exact: true }).fill('Shared conversation renamed by member')
    await rename.getByRole('button', { name: 'Save', exact: true }).click()
    await expect(rename).toHaveCount(0)
    await expect(member.getByRole('heading', { name: 'Shared conversation renamed by member', exact: true })).toBeVisible()
    await expect(member.getByRole('textbox', { name: 'Message', exact: true })).toBeDisabled()

    await page.goto(`${installationUrl}rules?rule=${task.id}`)
    await expect(page.getByText('Rights lost', { exact: true }).first()).toBeVisible()
    await page.goto(`${installationUrl}agents/${agents[0].id}?section=people`)
    await page.getByRole('list', { name: 'People who can use this agent' }).getByRole('switch', { name: `Allow ${memberEmail} to use ${agents[0].name}`, exact: true }).check()
    await expect(page.getByRole('list', { name: 'People who can use this agent' }).getByText('Can use this agent', { exact: true })).toBeVisible()
    await page.goto(installationUrl)
    await page.reload()
    await openSettings(page, 'Installation')
    await page.getByRole('button', { name: 'Share installation', exact: true }).click()
    await page.getByRole('button', { name: `Remove ${memberEmail}`, exact: true }).click()
    await expect(page.getByRole('region', { name: 'Installation sharing' }).getByText(memberEmail, { exact: true })).toHaveCount(0)
    expect((await page.request.get(publicUrl)).status()).toBe(200)
    await member.reload()
    await expect(member.getByRole('alert')).toContainText('no longer accessible')
    await page.getByLabel('Invite by email', { exact: true }).fill(memberEmail)
    await page.getByRole('button', { name: 'Send invitation', exact: true }).click()
    await expect(page.getByRole('region', { name: 'Installation sharing' }).getByText(memberEmail, { exact: true })).toBeVisible()
    await member.goto(`${url}/?invitations=1`)
    await member.getByRole('button', { name: 'Accept invitation', exact: true }).click()
    await expect(member).toHaveURL(/\/installations\/[^/]+\/$/)
    // Access belonged to the previous membership: a new invitation does not restore it.
    await expect.poll(async () => (await (await member.request.get(`${apiRoot}/usable-agents`)).json()).agentIds).toEqual([])
    await openSettings(member, 'Installation')
    await member.getByRole('navigation', { name: 'Settings sections' }).getByRole('link', { name: 'Sensitive zone', exact: true }).click()
    await member.getByRole('button', { name: 'Leave installation', exact: true }).click()
    await member.getByRole('button', { name: 'Confirm leaving', exact: true }).click()
    await expect(member.getByRole('heading', { name: 'No installations yet' })).toBeVisible()
    await page.getByRole('button', { name: 'Close sharing', exact: true }).click()
    await openSettings(page, 'Installation')
    await page.getByRole('button', { name: 'Share installation', exact: true }).click()
    await expect(page.getByText('No members yet.', { exact: true })).toBeVisible()
    const cancelledEmail = `cancelled-${Date.now()}@example.test`
    await page.getByLabel('Invite by email', { exact: true }).fill(cancelledEmail)
    await page.getByRole('button', { name: 'Send invitation', exact: true }).click()
    await page.getByRole('button', { name: `Cancel invitation to ${cancelledEmail}`, exact: true }).click()
    await expect(page.getByText('No pending invitations.', { exact: true })).toBeVisible()
    await page.getByRole('button', { name: 'Close sharing', exact: true }).click()
    await page.goto(`${installationUrl}rules?rule=${task.id}`)
    await expect(page.getByText('Creator left', { exact: true }).first()).toBeVisible()
    await expect(page.getByRole('button', { name: 'Run now', exact: true })).toHaveCount(0)
    await expect(page.getByRole('button', { name: 'Delete', exact: true })).toBeVisible()
  }
  finally {
    await memberContext.close()
    await Promise.all(children.map(async (child) => {
      if (child.exitCode !== null || child.signalCode !== null)
        return
      const exited = once(child, 'exit')
      child.kill('SIGTERM')
      await exited
    }))
    await new Promise<void>(resolve => mail.close(() => resolve()))
    await rm(root, { recursive: true, force: true })
    executeBeaconSql(database, `DROP SCHEMA ${schema} CASCADE`)
  }
})
