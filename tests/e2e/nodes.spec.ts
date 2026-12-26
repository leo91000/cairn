import type { Locator, Page } from '@playwright/test'
import type { ExecutionNode } from '../../packages/contracts/nodes'
import { randomUUID } from 'node:crypto'
import { MAIN_AGENT_ID } from '../../packages/contracts/constants'
import {
  signIn as authenticateWorkspace,
  expect,
  openChatDetails,
  test,
  useRelayForHttpMocks,
  workspacePath,
} from './fixtures'

function escape(text: string) {
  return text.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')
}

/** A machine's row in the fleet list. */
function nodeRow(page: Page, name: string) {
  return page.getByRole('list', { name: 'Machines' }).getByTestId('machine-card').filter({ has: nodeButton(page, name) })
}

/** The button that fills a machine's card and opens its side panel. */
function nodeButton(page: Page, name: string) {
  return page.getByRole('button', { name: new RegExp(`^${escape(name)},`) })
}

/** Opens a machine's side panel on one of its sections. */
async function openNode(page: Page, name: string, section?: 'Overview' | 'Access' | 'Storage' | 'Settings') {
  await nodeButton(page, name).click()
  const panel = page.getByRole('dialog', { name: new RegExp(`^${escape(name)}`) })
  await expect(panel).toBeVisible()
  if (section)
    await showSection(panel, section)
  return panel
}

async function showSection(panel: Locator, section: 'Overview' | 'Access' | 'Storage' | 'Settings') {
  await panel.getByRole('group', { name: 'Machine sections' }).getByRole('button', { name: section, exact: true }).click()
}

/** The value beside a label in a panel's figures. */
function figure(region: Locator, label: string) {
  return region.locator(`dt:text-is("${label}")`).locator('xpath=following-sibling::dd[1]')
}

test('shows disk accounting and keeps the storage draft revision through inventory polling', async ({ page, workspace }) => {
  test.setTimeout(60000)
  await useRelayForHttpMocks(page)
  const node: ExecutionNode = {
    revision: 'fixture',
    createdAt: 0,
    systemTags: [],
    runtimeSlots: null,
    nativeEnabled: false,
    browserGpuDisabled: false,
    nativeAccounts: [],
    nativeReviewedAgents: [],
    nativeModeRequest: null,
    nativeModeObserved: null,
    nativeModeProposal: null,
    nativeModeStatus: null,
    exclusiveReservation: null,
    exclusiveAgents: [],
    usage: null,
    budgetError: null,
    pressure: null,
    executionReady: false,
    maintenance: null,
    maintenanceError: null,
    maintenanceGeneration: null,
    maintenanceStartedAt: null,
    imageDigest: null,
    updateError: null,
    retainedRuns: null,
    diskCapacity: null,
    occupiedSlots: 0,
    availableSlots: 4,
    agents: [],
    staleDisks: { count: 2, diskMiB: 3072 },
    diskAccounting: null,
    storage: {
      reserveMiB: 10240,
      reservePercent: 5,
    },

    id: randomUUID(),
    name: 'Disk capacity fixture',
    local: false,
    accepting: true,
    revoked: false,
    status: 'online',
    tags: [],
    capabilities: {
      backend: 'firecracker',

      diskTotalMiB: 0,
      cpu: 8,
      memoryMiB: 16384,
      diskMiB: 92160,
      os: 'linux',
      arch: 'x86_64',
      kvm: true,

    },
    limits: { cpu: 4, memoryMiB: 8192, diskMiB: 102400 },
    slots: 4,
    runtimeId: 'development',
    lastSeen: Date.now(),
  }
  node.diskAccounting = {
    capturedAt: Date.now(),
    localBytes: 80 * 1024 ** 3,
    unusedGrantedBytes: 12 * 1024 ** 3,
    deduplicatedBytes: 3 * 1024 ** 3,
    estimatedStarts: 2,
    hostFreeBytes: 90 * 1024 ** 3,
  }
  node.exclusiveReservation = {
    id: 'reservation',
    nodeId: node.id,
    ownerChatId: randomUUID(),
    reason: 'GPU benchmark',
    state: 'acquired',
    renewalPending: false,
    error: null,
    createdAt: Date.now(),
    expiresAt: null,
    waitUntil: Date.now(),
    pausedChatIds: [],
    minimumAvailableMemoryMiB: 0,
  }
  await page.route('**/api/nodes', route => route.fulfill({ json: [node] }))
  const releases: string[] = []
  await page.route(`**/api/nodes/reservations/exclusive/${node.exclusiveReservation.id}/release`, async (route) => {
    releases.push(route.request().method())
    await route.fulfill({ status: 503, json: { error: 'The node is unreachable.' } })
  })
  await page.goto(workspacePath('/nodes'))
  await workspace.signIn(page)
  // Beside the space list, the narrowest desktop window still leaves the name a usable width.
  await page.setViewportSize({ width: 680, height: 900 })
  const machineName = nodeRow(page, 'Disk capacity fixture').getByText('Disk capacity fixture', { exact: true })
  await expect(machineName).toBeVisible()
  expect((await machineName.boundingBox())?.width ?? 0).toBeGreaterThanOrEqual(80)
  const sideways = () => page.evaluate(() => [document.documentElement, document.querySelector('main .page')!].map(element => element.scrollWidth - element.clientWidth))
  for (const width of [650, 680, 760]) {
    await page.setViewportSize({ width, height: 900 })
    await expect.poll(sideways, { message: `at ${width}px` }).toEqual([0, 0])
    await expect(page.getByRole('button', { name: 'Add a machine', exact: true })).toBeInViewport({ ratio: 1 })
  }

  await page.setViewportSize({ width: 1280, height: 800 })
  const panel = await openNode(page, 'Disk capacity fixture')
  // A failed action is reported inside the panel, above the page it covers.
  await panel.getByRole('button', { name: 'Release reservation', exact: true }).click()
  await expect(panel.getByRole('alert')).toContainText('The node is unreachable.')
  expect(releases).toEqual(['POST'])
  await showSection(panel, 'Storage')
  await panel.getByRole('button', { name: 'Free old disks', exact: true }).click()
  const cleaning = page.getByRole('dialog', { name: 'Free old disks on Disk capacity fixture' })
  await expect(cleaning.getByRole('button', { name: 'Delete 3 GiB', exact: true })).toBeVisible()
  // A newly opened dialog does not inherit the failed release.
  await expect(cleaning.getByRole('alert')).toHaveCount(0)
  await cleaning.getByRole('button', { name: 'Close dialog', exact: true }).click()
  await expect(cleaning).toHaveCount(0)
  await expect(panel).toBeVisible()
  // The write reached the manager but its response was lost. Resume by
  // reading the same batch, including through a transient status failure.
  const posts: string[] = []
  let reads = 0
  await page.route(`**/api/nodes/${node.id}/stale-disks/*`, async (route) => {
    if (route.request().method() === 'POST') {
      const body = route.request().postDataJSON()
      expect(body.confirm).toBe(true)
      posts.push(body.operationId)
      return route.abort('connectionreset')
    }

    expect(route.request().url()).toMatch(new RegExp(`/${posts[0]}$`))
    if (++reads === 1)
      return route.fulfill({ status: 502 })
    const pending = reads === 2 ? 1 : 0
    return route.fulfill({
      json: {
        operationId: posts[0],
        total: 2,
        pending,
        retrying: 0,
        freed: 1,
        freedMiB: 2048,
        failed: 1 - pending,
      },
    })
  })
  await panel.getByRole('button', { name: 'Free old disks', exact: true }).click()
  await cleaning.getByRole('button', { name: 'Delete 3 GiB', exact: true }).click()
  await expect(cleaning).toContainText('Reconnecting')
  await expect(cleaning).toContainText('Processed 1 of 2 disks', { timeout: 10000 })
  await expect(cleaning).toContainText('Freed 2 GiB · 1 deleted · 1 refused')
  await expect(cleaning).toHaveCount(0)
  expect(posts).toHaveLength(1)
  const details = panel.getByRole('region', { name: 'Disk capacity details' })
  await expect(figure(details, 'Stored locally')).toHaveText('80 GiB')
  await expect(figure(details, 'Deduplicated since Cairn started')).toHaveText('3 GiB')
  await expect(figure(details, 'Estimated starts before staging (8 GiB each)')).toHaveText('2')
  await expect(details).not.toContainText('Reclaimable, at least')
  await details.getByRole('button', { name: 'About Disk capacity', exact: true }).click()
  await expect(details.getByText('Disks remain on this machine')).toBeVisible()
  await page.keyboard.press('Escape')
  await page.setViewportSize({ width: 390, height: 844 })
  await expect(details).toBeVisible()
  expect(await details.evaluate(element => element.scrollWidth <= element.clientWidth)).toBe(true)
  await page.screenshot({ path: 'test-results/nodes-disk-accounting-phone.png', fullPage: true })
  await panel.getByRole('button', { name: 'Edit storage settings', exact: true }).click()
  const editor = page.getByRole('dialog', { name: 'Storage · Disk capacity fixture' })
  await editor.getByLabel('Minimum free disk (MiB)', { exact: true }).fill('4096')
  const requests: { revision: string, storage: ExecutionNode['storage'] }[] = []
  await page.route(`**/api/nodes/${node.id}/storage`, async (route) => {
    const input = route.request().postDataJSON()
    requests.push(input)
    if (input.revision !== node.revision) {
      await route.fulfill({ status: 409, json: { error: 'The node configuration changed. Reopen the editor.' } })
      return
    }

    node.storage = input.storage
    node.revision = 'saved'
    await route.fulfill({ json: node })
  })
  // Another editor changes a field this draft has not touched.
  node.revision = 'remote-change'
  node.storage.reservePercent = 10
  await page.waitForResponse(async response => response.request().method() === 'GET'
    && new URL(response.url()).pathname.endsWith('/api/nodes')
    && (await response.json())[0]?.revision === 'remote-change', { timeout: 15000 })
  await expect(editor.getByLabel('Minimum free disk (%)', { exact: true })).toHaveValue('5')
  await editor.getByRole('button', { name: 'Save storage settings', exact: true }).click()
  await expect(editor.getByRole('alert')).toContainText('The node configuration changed')
  expect(requests[0]?.revision).toBe('fixture')
  expect(node.storage.reservePercent).toBe(10)
  await editor.getByRole('button', { name: 'Close dialog', exact: true }).click()
  await panel.getByRole('button', { name: 'Edit storage settings', exact: true }).click()
  await expect(editor.getByLabel('Minimum free disk (%)', { exact: true })).toHaveValue('10')
  await editor.getByLabel('Minimum free disk (MiB)', { exact: true }).fill('2048')
  await editor.getByRole('button', { name: 'Save storage settings', exact: true }).click()
  await expect(editor).toHaveCount(0)
  expect(requests[1]?.revision).toBe('remote-change')
  expect(node.storage.reservePercent).toBe(10)
  expect(node.storage.reserveMiB).toBe(2048)
  expect(Object.keys(requests[1]!.storage).sort()).toEqual(['reserveMiB', 'reservePercent'])
})

test('registers, configures and revokes a node through the owner interface', async ({ page, workspace }) => {
  test.setTimeout(60000)
  // Requests are observed below, so they must go through HTTP.
  await useRelayForHttpMocks(page)
  await page.goto(workspacePath('/'))
  await authenticateWorkspace(page)
  await expect(page.locator('.shell')).toBeVisible({ timeout: 30000 })
  await page.goto(workspacePath('/nodes'))
  await page.getByRole('button', { name: 'Add a machine', exact: true }).click()
  await page.getByLabel('Machine name').fill('Browser Linux')
  await page.getByText('Connect directly instead').click()
  await page.getByLabel('Direct manager address', { exact: true }).fill(workspace.url)
  await page.getByRole('button', { name: 'Create enrollment code' }).click()
  const code = await page.getByLabel('Single-use enrollment code').textContent()
  expect(code).toHaveLength(43)
  const response = await page.request.post(`${workspace.installationUrl}/internal/nodes/enroll`, {
    data: {
      code,
      name: 'Browser Linux',
      runtimeId: 'development',
      capabilities: {
        os: 'linux',
        arch: 'x86_64',
        backend: 'firecracker',
        kvm: true,
        cpu: 8,
        memoryMiB: 16384,
        diskMiB: 65536,
        diskTotalMiB: 131072,
      },
    },
  })
  expect(response.ok()).toBe(true)
  // Once the machine connects, the last step asks who may use it; nothing is preselected.
  const grant = page.getByRole('dialog', { name: 'Who can use “Browser Linux”?' })
  await expect(grant).toBeVisible({ timeout: 20000 })
  await grant.getByRole('button', { name: 'About Agents', exact: true }).click()
  await expect(grant.getByText('You can change this later on each agent’s page.')).toBeVisible()
  await page.keyboard.press('Escape')
  await expect(grant.getByRole('checkbox', { name: 'Main agent', exact: true })).not.toBeChecked()
  await page.screenshot({ path: 'test-results/nodes-enrollment-grant.png' })
  await grant.getByRole('checkbox', { name: 'Main agent', exact: true }).check()
  await grant.getByRole('button', { name: 'Finish', exact: true }).click()
  await expect(grant).toHaveCount(0)
  const row = nodeRow(page, 'Browser Linux')
  await expect(row).toBeVisible()
  // Connected and set up: whatever the runtime reports, it is neither offline nor waiting for setup.
  await expect(row.locator('[data-state]')).not.toHaveAttribute('data-state', /^(offline|setup|revoked)$/)
  await expect(row).not.toContainText('No agent can use this machine yet')
  await expect(page.getByTestId('fleet-summary')).toContainText('1 connected · 0 of 4 slots in use')
  // It asks only once: the next refresh leaves the machine alone.
  await page.waitForResponse(reply => new URL(reply.url()).pathname.endsWith('/nodes') && reply.request().method() === 'GET', { timeout: 15000 })
  await expect(page.getByRole('dialog')).toHaveCount(0)
  await page.screenshot({ path: 'test-results/nodes-desktop.png' })
  const node = await openNode(page, 'Browser Linux', 'Access')
  await expect(node.getByRole('list', { name: 'Agents allowed' })).toContainText('Main agent')
  await expect(node).not.toContainText('No agent can run here yet.')
  await expect(node.getByRole('button', { name: /Choose agents|^Agents$/ })).toHaveCount(0)
  await expect(node.getByRole('link', { name: 'Manage access from the agents ›' })).toBeVisible()
  await showSection(node, 'Overview')
  await page.screenshot({ path: 'test-results/nodes-desktop-panel.png' })
  await page.emulateMedia({ colorScheme: 'dark' })
  await page.screenshot({ path: 'test-results/nodes-desktop-dark.png' })
  // Every width keeps the same facts, inside the card.
  for (const width of [1200, 800, 390]) {
    await page.setViewportSize({ width, height: 844 })
    for (const text of ['VM', 'Usage unavailable', '1 agent', '4 of 4 slots free'])
      await expect(row.getByText(text, { exact: true })).toBeVisible()
    await expect.poll(() => row.evaluate((card) => {
      const bounds = card.getBoundingClientRect()
      const cut = [...card.querySelectorAll('*')].filter(child => child.getClientRects().length).some((child) => {
        const box = child.getBoundingClientRect()
        return box.left < bounds.left - 1 || box.right > bounds.right + 1
      })
      const main = card.closest('main')!
      return cut || main.scrollWidth > main.clientWidth
    })).toBe(false)
  }

  await page.screenshot({ path: 'test-results/nodes-phone.png', fullPage: true })
  const name = (await row.getByText('Browser Linux', { exact: true }).boundingBox())!
  expect(name.width).toBeGreaterThan(70)
  expect((await row.boundingBox())!.width).toBeLessThanOrEqual(390)
  await showSection(node, 'Storage')
  await node.getByRole('button', { name: 'Edit storage settings', exact: true }).click()
  const storage = page.getByRole('dialog', { name: 'Storage · Browser Linux' })
  await expect(storage.getByLabel('Clean disk cache budget (MiB)')).toHaveCount(0)
  await expect(storage.getByLabel('Minimum free disk (MiB)')).toHaveValue('10240')
  await page.screenshot({ path: 'test-results/storage-phone.png' })
  await page.keyboard.press('Escape')
  await expect(storage).toHaveCount(0)
  await expect(node).toBeVisible()
  await showSection(node, 'Settings')
  await node.getByRole('button', { name: 'Configure' }).click()
  const dialog = page.getByRole('dialog', { name: 'Configure machine' })
  // Agent access is shown read-only; it is granted on each agent's page.
  await expect(dialog.getByRole('group', { name: 'Exclusive reservations' })).toHaveCount(0)
  await expect(dialog.getByRole('region', { name: 'Agents' })).toContainText('1 agent can run here: Main agent')
  const accept = await dialog.getByRole('checkbox', { name: 'Accept new work' }).boundingBox()
  const acceptLabel = await dialog.locator('label').filter({ hasText: 'Accept new work' }).boundingBox()
  expect(Math.abs(accept!.y + accept!.height / 2 - (acceptLabel!.y + acceptLabel!.height / 2))).toBeLessThan(2)
  expect(accept!.width).toBeLessThan(24)
  await dialog.getByLabel('Shared CPU budget').fill('4')
  await expect(dialog.getByLabel('Shared disk budget (GiB)')).toHaveAttribute('max', '128')
  await dialog.getByLabel('Shared disk budget (GiB)').fill('96')
  await dialog.getByLabel('Execution slots').fill('12')
  await dialog.getByLabel('Tags, separated by commas').fill('fast, linux')
  const configuring = page.waitForRequest(request => request.method() === 'PUT' && /\/nodes\/[^/]+$/.test(new URL(request.url()).pathname))
  await dialog.getByRole('button', { name: 'Save', exact: true }).click()
  await expect(dialog).toHaveCount(0)
  expect((await configuring).postDataJSON()).not.toHaveProperty('exclusiveAgents')
  await expect(figure(node, 'Shared CPU budget')).toHaveText('4 of 8 cores')
  await expect(figure(node, 'Tags')).toHaveText('fast · linux')
  await expect(figure(node, 'Execution slots')).toHaveText('12')
  await showSection(node, 'Overview')
  await expect(figure(node, 'CPU')).toContainText('4 cores')
  await expect(figure(node, 'Slots')).toContainText('12 of 12 free')
  const configured = (await workspace.api('/api/nodes')).find((value: { name: string }) => value.name === 'Browser Linux')
  expect(configured.limits.diskMiB).toBe(98304)
  await page.keyboard.press('Escape')
  await expect(node).toHaveCount(0)
  await page.getByRole('button', { name: 'Runtime settings' }).click()
  const synchronization = page.getByRole('dialog', { name: 'Machine runtime delays' })
  await expect(synchronization.getByLabel('Synchronization target (seconds)')).toHaveCount(0)
  await expect(synchronization.getByLabel('Publication cache budget (GiB)')).toHaveCount(0)
  await expect(synchronization.getByLabel('Maximum capacity wait (seconds)')).toHaveCount(0)
  await synchronization.getByLabel('Pause after disconnection (seconds)').fill('30')
  await expect(synchronization.getByLabel('Recovery points to retain')).toHaveCount(0)
  await synchronization.getByRole('button', { name: 'Save', exact: true }).click()
  await expect(synchronization).toHaveCount(0)
  expect(await workspace.api('/api/nodes/settings')).toEqual({ disconnectTimeoutSeconds: 30, shutdownTimeoutSeconds: 300 })
  await openNode(page, 'Browser Linux', 'Settings')
  await node.getByRole('button', { name: 'Revoke', exact: true }).click()
  await page.getByRole('dialog', { name: 'Revoke machine' }).getByRole('button', { name: 'Revoke machine' }).click()
  await expect(node).toHaveCount(0)
  await expect(row).toHaveCount(0)
  // The dialog returns focus to the list the revoked machine left.
  await expect(page.getByRole('heading', { name: 'Your machines', level: 2 })).toBeFocused()
  await page.getByRole('button', { name: 'Show revoked machines (1)' }).click()
  await expect(row).toContainText('Revoked')
  await openNode(page, 'Browser Linux')
  await expect(node).toContainText('This machine no longer has access')
  await expect(node.getByRole('button', { name: 'Configure' })).toHaveCount(0)
})

test('conversation placement distinguishes a preference from a strict pin and shows local disk usage', async ({ page, workspace }) => {
  test.setTimeout(60000)
  await useRelayForHttpMocks(page)
  const chat = await workspace.api('/api/chats', 'POST', {})
  await workspace.api(`/api/chats/${chat.id}/messages`, 'POST', { id: randomUUID(), text: 'Inspect the fixture' })
  await expect.poll(async () => (await workspace.api(`/api/chats/${chat.id}`)).execution?.status, { timeout: 20000 }).toBe('succeeded')
  const detail = await workspace.api(`/api/chats/${chat.id}`)
  const invitation = await workspace.api('/api/nodes/enrollments', 'POST', { name: 'Recovery server' })
  const response = await page.request.post(`${workspace.installationUrl}/internal/nodes/enroll`, {
    data: {
      code: invitation.code,
      name: 'Recovery server',
      runtimeId: 'development',
      capabilities: {
        os: 'linux',
        arch: 'x86_64',
        backend: 'firecracker',
        kvm: true,
        cpu: 8,
        memoryMiB: 16384,
        diskMiB: 65536,
        diskTotalMiB: 65536,
      },
    },
  })
  expect(response.ok()).toBe(true)
  const node = await response.json()
  const heartbeat = async () => {
    // Legacy seeds bypass the manager's writer. A node heartbeat supplies a
    // real commit notification instead of relying on an empty scheduler pass.
    const reply = await page.request.post(`${workspace.installationUrl}/internal/nodes/heartbeat`, {
      headers: { authorization: `Bearer ${node.token}` },
      data: { runtimeId: 'development' },
    })
    expect(reply.ok()).toBe(true)
  }

  const destinationInvitation = await workspace.api('/api/nodes/enrollments', 'POST', { name: 'Destination server' })
  const destinationResponse = await page.request.post(`${workspace.installationUrl}/internal/nodes/enroll`, {
    data: {
      code: destinationInvitation.code,
      name: 'Destination server',
      runtimeId: 'development',
      capabilities: {
        os: 'linux',
        arch: 'x86_64',
        backend: 'firecracker',
        kvm: true,
        cpu: 8,
        memoryMiB: 16384,
        diskMiB: 65536,
        diskTotalMiB: 65536,
      },
    },
  })
  expect(destinationResponse.ok()).toBe(true)
  const destinationNode = await destinationResponse.json()
  const agent = (await workspace.api('/api/agents')).find((agent: { id: string }) => agent.id === detail.execution.snapshot.agent.id)
  await workspace.api(`/api/agents/${agent.id}`, 'PUT', { ...agent, access: { ...agent.access, nodes: [node.nodeId, destinationNode.nodeId] } })
  workspace.service.store.updateRun(chat.id, { nodeId: node.nodeId, resources: { cpu: 2, memoryMiB: 4096, diskMiB: 32768 } } as any)
  await page.goto(workspacePath(`/chats/${chat.id}`))
  await authenticateWorkspace(page)
  const overview = page.getByRole('button', { name: 'Conversation panel', exact: true })
  await overview.click()
  const runner = page.getByRole('button', { name: 'Execution machine', exact: true })
  await runner.click()
  const placementDialog = page.getByRole('region', { name: 'Execution machine', exact: true })
  await expect(placementDialog.getByRole('button', { name: 'Move…' })).toBeVisible()
  await page.keyboard.press('Escape')
  await expect(runner).toBeFocused()
  await page.getByRole('button', { name: 'Close conversation panel' }).click()
  // Routine local storage stays out of the header; the menu names the node.
  const chip = page.locator('.chat-header').getByRole('button', { name: /^Execution machine/ })
  const details = overview
  const nodeAction = runner
  await details.click()
  await expect(nodeAction).toHaveAccessibleDescription(/^Recovery server · /)
  await expect(nodeAction).toHaveAccessibleDescription('Recovery server · Local disk', { timeout: 30000 })
  await expect(chip).toHaveCount(0)
  await nodeAction.click()
  const panel = placementDialog.or(page.getByRole('dialog', { name: 'Execution machine', exact: true }))
  await expect(panel).toContainText('Local workspace storage')
  // The placement choices share the panel's full width.
  const placement = panel.getByRole('group', { name: 'Placement', exact: true })
  // The boxes are read one after the other, so wait until the opening panel rests.
  await expect.poll(async () => {
    const group = (await placement.boundingBox())!
    const fixed = (await placement.getByRole('button', { name: 'Fix to a machine' }).boundingBox())!
    return group.x + group.width - (fixed.x + fixed.width)
  }).toBeLessThan(5)
  const save = panel.getByRole('button', { name: 'Save preference' })
  await expect(save).toBeDisabled()
  await panel.getByRole('button', { name: 'Prefer a machine' }).click()
  await panel.getByRole('combobox', { name: 'Machine', exact: true }).click()
  await panel.getByRole('option', { name: 'Recovery server', exact: true }).click()
  await save.click()
  await expect.poll(async () => (await workspace.api(`/api/nodes/placement/${chat.id}`)).preferredNodeId).toBe(node.nodeId)
  await expect(save).toBeDisabled()
  await panel.getByRole('button', { name: 'Fix to a machine' }).click()
  await save.click()
  await expect.poll(async () => (await workspace.api(`/api/nodes/placement/${chat.id}`)).pinnedNodeId).toBe(node.nodeId)
  await page.keyboard.press('Escape')
  await expect(panel).toHaveCount(0)
  await expect(nodeAction).toBeFocused()
  // A legacy native file workspace is only saved once execution stops.
  workspace.service.store.updateRun(chat.id, {
    status: 'running',
    executionBackend: 'native',
    storage: { mode: 'native', localBytes: 191392768 },
  } as any)
  await heartbeat()
  await expect(nodeAction).toHaveAccessibleDescription(/Local disk/, { timeout: 15000 })
  // A running native conversation synchronizes like a VM: its last sync stays visible.
  workspace.service.store.updateRun(chat.id, { storage: { mode: 'native', localBytes: 191392768 } } as any)
  await heartbeat()
  await expect(nodeAction).toHaveAccessibleDescription(/Local disk/, { timeout: 15000 })
  await expect(chip).toHaveCount(0)
  const nativePlacement = await workspace.api(`/api/nodes/placement/${chat.id}`)
  let privilegeStatus = 'pending'
  const privilegeGeneration = randomUUID()
  await page.route(`**/nodes/placement/${chat.id}`, route => route.fulfill({
    json: {
      ...nativePlacement,
      nodes: nativePlacement.nodes.map((candidate: { id: string }) => candidate.id !== node.nodeId
        ? candidate
        : {
            ...candidate,
            nativeModeStatus: privilegeStatus,
            nativeModeRequest: { mode: 'administrator', generation: privilegeGeneration },
            nativeModeObserved: {
              mode: privilegeStatus === 'applied' ? 'administrator' : 'protected',
              generation: privilegeStatus === 'applied' ? privilegeGeneration : null,
              status: privilegeStatus,
            },
          }),
    },
  }))
  await nodeAction.click()
  await expect(panel).toContainText('Last execution: Native protected · shared host GPU · checkpoints between turns')
  await expect(panel).toContainText('Machine privilege change in progress; current privileges are unconfirmed. New placements are blocked.')
  privilegeStatus = 'failed'
  await expect(panel).toContainText('Machine privilege change failed; current privileges are unconfirmed. New placements are blocked.')
  privilegeStatus = 'applied'
  await expect(panel).toContainText('Confirmed machine mode: Native administrator')
  await expect(panel).toContainText('Last execution: Native protected')
  await page.keyboard.press('Escape')
  await expect(panel).toHaveCount(0)
  await page.unroute(`**/nodes/placement/${chat.id}`)
  workspace.service.store.updateRun(chat.id, { status: 'succeeded', sessionId: null, executionBackend: null } as any)
  workspace.service.store.updateRun(chat.id, {
    storage: {
      mode: 'vm-image',
      localBytes: 191392768,
    },
  } as any)
  await heartbeat()
  await expect(nodeAction).toHaveAccessibleDescription('Recovery server · Local disk', { timeout: 15000 })
  await nodeAction.click()
  await expect(panel).toContainText('Local VM disk image')
  await expect(panel).toContainText('182.5 MiB on this machine')
  workspace.service.store.updateRun(chat.id, {
    storage: {
      mode: 'vm-image',
      localBytes: 191392768,
      waitingFor: 'disk-space',
    },
  } as any)
  await heartbeat()
  // A full disk is visible in the header.
  await expect(panel).toContainText('Disk full', { timeout: 15000 })
  await expect(page.locator('.chat-header .sr-only[role="status"]')).toHaveText('Disk full')
  await expect(panel).toContainText('Paused until disk space is available.')
  await page.screenshot({ path: 'test-results/execution-desktop.png' })
  await page.keyboard.press('Escape')
  await expect(nodeAction).toBeFocused()
  await page.getByRole('button', { name: 'Close conversation panel' }).click()
  for (const width of [1440, 700]) {
    await page.setViewportSize({ width, height: 720 })
    await expect(details).toHaveAccessibleDescription(/Disk full/)
    await expect(chip).toHaveCount(0)
  }

  await page.setViewportSize({ width: 1280, height: 720 })
  // A node problem already there when the conversation opens is not news.
  await page.reload()
  await expect(details).toHaveAccessibleDescription(/Disk full/)
  await page.waitForTimeout(1500)
  await expect(page.locator('.chat-header .sr-only[role="status"]')).toHaveText('')
  await details.click()
  await nodeAction.click()
  await expect(panel).toBeVisible()
  workspace.service.store.updateRun(chat.id, {
    storage: {
      mode: 'vm-image',
      localBytes: 191392768,
      waitingFor: null,
    },
  } as any)
  await heartbeat()
  await expect(panel).toContainText('Local disk', { timeout: 15000 })
  await page.keyboard.press('Escape')
  await expect(panel).toHaveCount(0)
  await expect(chip).toHaveCount(0)
  await expect(nodeAction).toBeFocused()
  await page.getByRole('button', { name: 'Close conversation panel' }).click()
  await page.setViewportSize({ width: 390, height: 844 })
  // Phones reach the runner from the conversation menu and the Connection sheet, not above the conversation.
  const header = page.getByRole('button', { name: 'Execution machine', exact: true }).filter({ visible: true })
  await expect(header).toHaveCount(0)
  await details.click()
  const sheet = page.getByTestId('conversation-panel')
  await expect(sheet.getByRole('button', { name: 'Execution machine', exact: true })).toHaveAccessibleDescription(/^Recovery server · /)
  // Execution replaces the menu without stacking a second sheet.
  await sheet.getByRole('button', { name: 'Execution machine', exact: true }).click()
  await expect(panel).toBeVisible()
  await expect(sheet.getByRole('region', { name: 'Execution machine' })).toBeVisible()
  await page.keyboard.press('Escape')
  await expect(panel).toHaveCount(0)
  await expect(nodeAction).toBeFocused()
  await sheet.getByRole('button', { name: 'Connection', exact: true }).click()
  const connection = page.getByRole('dialog', { name: 'Connection', exact: true })
  await expect(connection.getByRole('button', { name: 'Execution machine', exact: true })).toContainText('Recovery server')
  await header.click()
  await expect(panel).toBeVisible()
  // From the low Connection sheet the details open as a full-width bottom sheet, not a squeezed popover.
  const box = await panel.boundingBox()
  expect(box!.x).toBe(0)
  expect(box!.width).toBe(390)
  expect(Math.round(box!.y + box!.height)).toBe(844)
  expect(box!.height).toBeGreaterThan(360)
  expect(await panel.evaluate(element => element.scrollHeight - element.clientHeight)).toBeLessThanOrEqual(1)
  await expect(panel.getByRole('button', { name: 'Save preference' })).toBeInViewport()
  await panel.getByRole('button', { name: 'Move…' }).click()
  const move = page.getByRole('dialog', { name: 'Move to another machine', exact: true })
  await expect(move.getByText('The current turn stops and open questions close.', { exact: true })).toBeVisible()
  await move.getByRole('button', { name: 'About Moving to another machine', exact: true }).click()
  await expect(move.getByText('Cairn keeps that wait, its recorded results and queued messages until your next message')).toBeVisible()
  await page.keyboard.press('Escape')
  await move.getByRole('combobox', { name: 'Destination', exact: true }).click()
  await move.getByRole('option', { name: 'Destination server · Firecracker VM', exact: true }).click()
  await expect(move.getByRole('combobox', { name: 'Destination', exact: true })).toHaveValue('Destination server · Firecracker VM')
  await expect(move.getByRole('button', { name: 'Move now' })).toBeEnabled()
  await expect(move.getByRole('spinbutton')).toHaveCount(0)
  // Omission preserves existing tag constraints; an explicit [] would clear them.
  const movePath = `**/nodes/placement/${chat.id}/move`
  let expiredChoice = false
  await page.route(movePath, async (route) => {
    expect(route.request().postDataJSON()).not.toHaveProperty('requiredTags')
    if (expiredChoice)
      expect(route.request().postDataJSON().discardWorkingFiles).toBe(false)
    else
      expect(route.request().postDataJSON().discardWorkingFiles).toBe(true)
    await route.fulfill({ json: { status: 'moving', nodeId: destinationNode.nodeId } })
  })
  await expect(move).toContainText('This conversation\'s working files will be lost. Its history, attachments and artifacts are kept.')
  await page.screenshot({ path: 'test-results/node-change-confirm.png' })
  await move.getByRole('button', { name: 'Move now' }).click()
  await expect(move).toHaveCount(0)
  expiredChoice = true
  workspace.service.store.updateRun(chat.id, { environmentExpired: true, environmentExpiredAt: Date.now(), environmentExpirationCause: 'node-change' } as any)
  await heartbeat()
  await panel.getByRole('button', { name: 'Move…' }).click()
  await expect(move).toContainText('The previous environment expired')
  await expect(move).not.toContainText('working files will be lost')
  await page.screenshot({ path: 'test-results/expired-node-choice.png' })
  await move.getByRole('button', { name: 'Move now' }).click()
  await expect(move).toHaveCount(0)
  workspace.service.store.updateRun(chat.id, { environmentExpired: false } as any)
  await page.unroute(movePath)
  await page.screenshot({ path: 'test-results/execution-phone.png' })
  await page.mouse.click(5, 5)
  await expect(panel).toHaveCount(0)
  await expect(header).toBeFocused()
  workspace.service.store.updateRun(chat.id, { storage: { mode: 'vm-image', waitingFor: 'storage-observation' } } as any)
  await heartbeat()
  await expect(header).toContainText('Checking storage', { timeout: 15000 })
  await page.emulateMedia({ colorScheme: 'dark' })
  await header.click()
  await expect(panel).toContainText('Paused until storage can be checked; resumes automatically')
  await page.screenshot({ path: 'test-results/execution-phone-error-dark.png' })
  await page.keyboard.press('Escape')
  await connection.getByRole('button', { name: 'Close dialog', exact: true }).click()
  await expect(connection).toHaveCount(0)

  // Members see their role but neither the runner nor the installation settings.
  await page.route('**/api/account/session', async (route) => {
    const session = await (await route.fetch()).json()
    session.installations = session.installations.map((installation: object) => ({ ...installation, role: 'member' }))
    await route.fulfill({ json: session })
  })
  await page.reload()
  // Members see no execution node: neither in the desktop dropdown nor in the phone sheet.
  await page.setViewportSize({ width: 1280, height: 800 })
  const desktop = await openChatDetails(page)
  await expect(desktop.action('Connection')).toBeVisible()
  await expect(desktop.action('Execution machine')).toHaveCount(0)
  await page.keyboard.press('Escape')
  await expect(desktop.details).toHaveCount(0)
  await page.setViewportSize({ width: 390, height: 844 })
  const phone = await openChatDetails(page)
  await expect(phone.action('Execution machine')).toHaveCount(0)
  await phone.action('Connection').click()
  await expect(connection.getByText('Role', { exact: true }).locator('..')).toContainText('Member')
  await expect(connection.getByText('Runner', { exact: true })).toHaveCount(0)
  await expect(connection.getByRole('button', { name: 'Execution machine', exact: true })).toHaveCount(0)
  await expect(connection.getByRole('button', { name: 'Installation settings', exact: true })).toHaveCount(0)
  await connection.getByRole('button', { name: 'Close dialog', exact: true }).click()
  await page.unroute('**/api/account/session')
  await page.reload()
  const composer = page.getByRole('textbox', { name: 'Message', exact: true })
  await composer.focus()
  await page.setViewportSize({ width: 390, height: 700 })
  await expect(composer).toBeFocused()
})

test('finishing the first step keeps an agent allowed while it was open', async ({ page, workspace }) => {
  test.setTimeout(60000)
  const nightShift = await workspace.api('/api/agents', 'POST', { name: 'Night shift', access: { nodes: [] } })
  // The server only grants agents of the node's backend: a native agent is shown, but cannot be chosen.
  // Native agents need a native node, so this one is only listed by the page.
  await page.route('**/api/agents', async (route) => {
    if (route.request().method() !== 'GET') {
      await route.continue()
      return
    }

    const response = await route.fetch()
    const { agents } = await response.json()
    const main = agents.find((item: { id: string }) => item.id === MAIN_AGENT_ID)
    await route.fulfill({
      response,
      json: {
        agents: [...agents, {
          ...main,
          id: randomUUID(),
          name: 'Native helper',
          access: { ...main.access, backend: 'native', nodes: [randomUUID()] },
        }],
      },
    })
  })
  // The finishing request is observed below, so it must go through HTTP.
  await useRelayForHttpMocks(page)
  await page.goto(workspacePath('/'))
  await authenticateWorkspace(page)
  await expect(page.locator('.shell')).toBeVisible({ timeout: 30000 })
  await page.goto(workspacePath('/nodes'))
  await page.getByRole('button', { name: 'Add a machine', exact: true }).click()
  await page.getByLabel('Machine name').fill('Shared Linux')
  await page.getByText('Connect directly instead').click()
  await page.getByLabel('Direct manager address', { exact: true }).fill(workspace.url)
  await page.getByRole('button', { name: 'Create enrollment code' }).click()
  const code = await page.getByLabel('Single-use enrollment code').textContent()
  const response = await page.request.post(`${workspace.installationUrl}/internal/nodes/enroll`, {
    data: {
      code,
      name: 'Shared Linux',
      runtimeId: 'development',
      capabilities: {
        os: 'linux',
        arch: 'x86_64',
        backend: 'firecracker',
        kvm: true,
        cpu: 8,
        memoryMiB: 16384,
        diskMiB: 65536,
        diskTotalMiB: 65536,
      },
    },
  })
  expect(response.ok()).toBe(true)
  const { nodeId } = await response.json()
  const grant = page.getByRole('dialog', { name: 'Who can use “Shared Linux”?' })
  await expect(grant).toBeVisible({ timeout: 20000 })
  const night = grant.getByRole('checkbox', { name: /^Night shift/ })
  await expect(night).not.toBeChecked()
  await expect(night).toBeEnabled()
  const native = grant.getByRole('checkbox', { name: /^Native helper/ })
  await expect(native).toBeDisabled()
  await expect(native).not.toBeChecked()
  await expect(grant.locator('label').filter({ hasText: 'Native helper' })).toContainText('Uses native execution: only native machines can run it')

  // Meanwhile, the owner allows Night shift on this machine from its agent page in another window.
  const agent = (await workspace.api('/api/agents')).find((item: { id: string }) => item.id === nightShift.id)
  await workspace.api(`/api/agents/${agent.id}`, 'PUT', { ...agent, access: { ...agent.access, nodes: [nodeId] } })
  await expect(night).toBeChecked({ timeout: 15000 })
  await expect(night).toBeDisabled()
  await expect(grant.locator('label').filter({ hasText: 'Night shift' })).toContainText('Already allowed on this machine')

  const finishing = page.waitForResponse(response => response.request().method() === 'PUT' && new URL(response.url()).pathname.endsWith(`/nodes/${nodeId}/agents`))
  await grant.getByRole('checkbox', { name: 'Main agent', exact: true }).check()
  await grant.getByRole('button', { name: 'Finish', exact: true }).click()
  const granted = await finishing
  expect(granted.ok()).toBe(true)
  await expect(grant).toHaveCount(0)
  // Finishing only adds the chosen agents: it never replaces the machine's list.
  expect(granted.request().postDataJSON()).toEqual({ agentIds: [MAIN_AGENT_ID], add: true })
  const saved = (await workspace.api('/api/nodes')).find((node: { id: string }) => node.id === nodeId)
  expect(saved.agents.map((item: { id: string }) => item.id).sort()).toEqual([MAIN_AGENT_ID, nightShift.id].sort())
})

const nativeCapabilities = {
  backend: 'native',
  os: 'linux',
  arch: 'x86_64',
  cpu: 8,
  memoryMiB: 16384,
  diskMiB: 65536,
  diskTotalMiB: 65536,
  kvm: false,
}

test('shows native supervisor recovery in the fleet and node overview', async ({ page, workspace }) => {
  const name = 'Previous supervisor'
  const invitation = await workspace.api('/api/nodes/enrollments', 'POST', { name, backend: 'native' })
  const nodes = `${workspace.installationUrl}/internal/nodes`
  const enrollment = await page.request.post(`${nodes}/enroll`, {
    data: {
      code: invitation.code,
      name,
      runtimeId: 'development',
      capabilities: nativeCapabilities,
    },
  })
  expect(enrollment.ok()).toBe(true)
  const headers = { authorization: `Bearer ${(await enrollment.json()).token}` }
  const release = await page.request.post(`${nodes}/native-release`, { headers, data: {} })
  expect(release.status()).toBe(422)
  const heartbeat = await page.request.post(`${nodes}/heartbeat`, { headers, data: { runtimeId: 'previous-release' } })
  expect(heartbeat.status()).toBe(422)

  await page.goto(workspacePath('/nodes'))
  await authenticateWorkspace(page)
  const recovery = 'Rerun the installation command shown by the manager, then restart cairn-native-node when the machine is idle.'
  const row = nodeRow(page, name)
  await expect(row).toContainText(recovery)
  await expect(row.getByText(recovery, { exact: false })).not.toHaveCSS('white-space', 'nowrap')
  const panel = await openNode(page, name)
  await expect(panel.getByRole('region', { name: 'Health' })).toContainText(recovery)
})

test('native enrollment requires explicit people and native agent grants', async ({ page, workspace }) => {
  test.setTimeout(90000)
  // A native agent already runs on another native machine.
  const laptopInvitation = await workspace.api('/api/nodes/enrollments', 'POST', { name: 'Native laptop', backend: 'native' })
  const laptop = await page.request.post(`${workspace.installationUrl}/internal/nodes/enroll`, {
    data: {
      code: laptopInvitation.code,
      name: 'Native laptop',
      runtimeId: 'development',
      capabilities: nativeCapabilities,
    },
  })
  expect(laptop.ok()).toBe(true)
  const agent = await workspace.api('/api/agents', 'POST', { name: 'Native worker', access: { backend: 'native', nodes: [(await laptop.json()).nodeId] } })
  await useRelayForHttpMocks(page)
  await page.goto(workspacePath('/nodes'))
  await authenticateWorkspace(page)
  await page.getByRole('button', { name: 'Add a machine', exact: true }).click()
  const enrollment = page.getByRole('dialog', { name: 'Add a machine', exact: true })
  await enrollment.getByRole('combobox', { name: 'Execution backend' }).click()
  await page.getByRole('option', { name: 'Native process · trusted people only', exact: true }).click()
  await expect(enrollment.getByText('Weaker isolation than a VM. Linux x86-64 with systemd.', { exact: true })).toBeVisible()
  await enrollment.getByLabel('Machine name').fill('Native desktop')
  await enrollment.getByText('Connect directly instead').click()
  await enrollment.getByLabel('Direct manager address', { exact: true }).fill(workspace.url)
  await enrollment.getByRole('button', { name: 'Create enrollment code' }).click()
  const code = await enrollment.getByLabel('Single-use enrollment code').textContent()
  const response = await page.request.post(`${workspace.installationUrl}/internal/nodes/enroll`, {
    data: {
      code,
      name: 'Native desktop',
      runtimeId: 'development',
      capabilities: nativeCapabilities,
    },
  })
  expect(response.ok()).toBe(true)
  const desktop = (await response.json()).nodeId as string

  // Once connected, the machine is configured first: trusted people, then who may use it.
  const dialog = page.getByRole('dialog', { name: 'Configure machine' })
  await expect(dialog).toBeVisible({ timeout: 20000 })
  await expect(dialog.getByLabel('Execution slots')).toBeEnabled()
  await dialog.getByLabel('Execution slots').fill('6')
  await expect(dialog.getByRole('group', { name: 'Exclusive reservations' })).toHaveCount(0)
  await expect(dialog.getByLabel('Enable native execution')).not.toBeChecked()
  await expect(dialog.getByRole('group', { name: 'Trusted people', exact: true })).toBeVisible()
  await dialog.getByRole('button', { name: 'About Slots and shared budgets', exact: true }).click()
  await expect(dialog.getByText('All slots share these budgets.')).toBeVisible()
  await page.keyboard.press('Escape')
  const callers = await workspace.api('/api/nodes/native-callers')
  expect(callers.length).toBeGreaterThan(0)
  await dialog.getByLabel(callers[0].email, { exact: true }).check()
  await dialog.getByLabel('Enable native execution').check()
  // Agent browsers use the graphics card unless someone turns it off for this machine.
  await expect(dialog.getByLabel('Use the graphics card for agent browsers', { exact: true })).toBeChecked()
  const saving = page.waitForResponse(response => response.request().method() === 'PUT' && new URL(response.url()).pathname.endsWith(`/nodes/${desktop}`))
  await dialog.getByRole('button', { name: 'Save', exact: true }).click()
  expect((await saving).ok()).toBe(true)
  await expect(dialog).toHaveCount(0)
  const configured = (await workspace.api('/api/nodes')).find((value: { id: string }) => value.id === desktop)
  expect(configured).toMatchObject({
    nativeEnabled: true,
    nativeAccounts: [callers[0].id],
    slots: 6,
    browserGpuDisabled: false,
  })

  const grant = page.getByRole('dialog', { name: 'Who can use “Native desktop”?' })
  await expect(grant).toBeVisible()
  const main = grant.getByRole('checkbox', { name: /^Main agent/ })
  await expect(main).toBeDisabled()
  await expect(grant.locator('label').filter({ hasText: 'Main agent' })).toContainText('Runs in a Firecracker VM: set it to native execution on its page first')
  const finishing = page.waitForResponse(response => response.request().method() === 'PUT' && new URL(response.url()).pathname.endsWith(`/nodes/${desktop}/agents`))
  await grant.getByRole('checkbox', { name: /^Native worker/ }).check()
  await grant.getByRole('button', { name: 'Finish', exact: true }).click()
  const granted = await finishing
  expect(granted.ok()).toBe(true)
  await expect(grant).toHaveCount(0)
  expect(granted.request().postDataJSON()).toEqual({ agentIds: [agent.id], add: true })
  const node = await openNode(page, 'Native desktop')
  await expect(node).toContainText('Native process')
  // Native directories honor the node storage policy.
  await showSection(node, 'Storage')
  await expect(node.getByRole('button', { name: 'Edit storage settings', exact: true })).toBeVisible()
  await showSection(node, 'Settings')
  await node.getByRole('button', { name: 'Revoke', exact: true }).click()
  const revoke = page.getByRole('dialog', { name: 'Revoke machine', exact: true })
  await expect(revoke).toContainText('The working files of every conversation on this machine will be lost. Their history, attachments and artifacts are kept.')
  await page.screenshot({ path: 'test-results/node-revoke-confirm.png' })
  await expect(revoke).toContainText('mounts=$(findmnt -rno TARGET)')
  await revoke.getByRole('button', { name: 'About Uninstalling the machine', exact: true }).click()
  await expect(revoke.getByText('the command lists it and stops before deleting anything')).toBeVisible()
  // Escape closes the explanation first, then the dialog.
  await page.keyboard.press('Escape')
  await expect(revoke).toBeVisible()
  await page.keyboard.press('Escape')
  await expect(revoke).toHaveCount(0)
  // Agents are granted on their own page; the panel lists them read-only.
  await showSection(node, 'Access')
  await expect(node.getByRole('list', { name: 'Agents allowed' })).toContainText(agent.name)
  await expect(node).toContainText('Enabled · 1 trusted person')
  expect((await workspace.api('/api/agents')).find((item: { id: string }) => item.id === agent.id).access.nodes).toContain(desktop)

  await showSection(node, 'Settings')
  await node.getByRole('button', { name: 'Configure', exact: true }).click()
  await expect(dialog.getByLabel('Execution slots')).toHaveValue('6')
  await expect(dialog.getByLabel(callers[0].email, { exact: true })).toBeChecked()
  await dialog.getByLabel('Enable native execution').uncheck()
  await dialog.getByLabel('Use the graphics card for agent browsers', { exact: true }).uncheck()
  await dialog.getByRole('button', { name: 'Save', exact: true }).click()
  await expect(dialog).toHaveCount(0)
  // Configuring it again does not ask who may use it.
  await expect(grant).toHaveCount(0)
  expect((await workspace.api('/api/nodes')).find((value: { id: string }) => value.id === desktop).nativeEnabled).toBe(false)
  expect((await workspace.api('/api/nodes')).find((value: { id: string }) => value.id === desktop).browserGpuDisabled).toBe(true)
  expect((await workspace.api('/api/nodes')).find((value: { id: string }) => value.id === desktop).slots).toBe(6)
})

test('switching a machine to native enrolls it again and retires the previous node', async ({ page, workspace }) => {
  test.setTimeout(90000)
  const chat = await workspace.api('/api/chats', 'POST', {})
  await workspace.api(`/api/chats/${chat.id}/messages`, 'POST', { id: randomUUID(), text: 'Inspect the fixture' })
  // Only its placement matters here: earlier journeys may leave the main agent without a free node.
  await expect.poll(async () => (await workspace.api(`/api/chats/${chat.id}`)).execution?.chatId, { timeout: 20000 }).toBeTruthy()
  const enroll = async (code: string, capabilities: Record<string, unknown>) => {
    const response = await page.request.post(`${workspace.installationUrl}/internal/nodes/enroll`, {
      data: {
        code,
        name: 'Workstation',
        runtimeId: 'development',
        capabilities,
      },
    })
    expect(response.ok()).toBe(true)
    return (await response.json()).nodeId as string
  }

  const machine = {
    os: 'linux',
    arch: 'x86_64',
    backend: 'firecracker',
    cpu: 8,
    memoryMiB: 16384,
    diskMiB: 65536,
    diskTotalMiB: 65536,
  }
  const vm = await enroll((await workspace.api('/api/nodes/enrollments', 'POST', { name: 'Workstation' })).code, { ...machine, kvm: true })
  const main = (await workspace.api('/api/agents')).find((agent: { id: string }) => agent.id === MAIN_AGENT_ID)
  await workspace.api(`/api/agents/${MAIN_AGENT_ID}`, 'PUT', { ...main, access: { ...main.access, nodes: [...main.access.nodes, vm] } })
  await workspace.api(`/api/nodes/placement/${chat.id}`, 'PUT', { selection: { pinnedNodeId: vm, preferredNodeId: null } })

  await useRelayForHttpMocks(page)
  await page.goto(workspacePath('/nodes'))
  await authenticateWorkspace(page)
  const workstation = await openNode(page, 'Workstation', 'Settings')
  await workstation.getByRole('button', { name: 'Switch to native', exact: true }).click()
  // The panel closes: the switch continues in its own steps.
  await expect(workstation).toHaveCount(0)
  const switching = page.getByRole('dialog', { name: 'Switch Workstation to native process', exact: true })
  await expect(switching.getByLabel('Machine name')).toHaveValue('Workstation')
  // The backend is the point of the switch: it is not offered again.
  await expect(switching.getByRole('combobox', { name: 'Execution backend' })).toHaveCount(0)
  await expect(switching.getByText('Weaker isolation than a VM. Linux x86-64 with systemd.', { exact: true })).toBeVisible()
  await switching.getByText('Connect directly instead').click()
  await switching.getByLabel('Direct manager address', { exact: true }).fill(workspace.url)
  await switching.getByRole('button', { name: 'Create enrollment code' }).click()
  const code = await switching.getByLabel('Single-use enrollment code').textContent()
  // A different invitation can connect first, even with the same name and backend.
  const other = await workspace.api('/api/nodes/enrollments', 'POST', { name: 'Workstation', backend: 'native' })
  const unrelated = await enroll(other.code, {
    ...machine,
    backend: 'native',
    kvm: false,
  })
  await page.waitForResponse(async response => response.request().method() === 'GET'
    && new URL(response.url()).pathname.endsWith('/api/nodes')
    && (await response.json()).some((node: { id: string }) => node.id === unrelated))
  await expect(switching).toBeVisible()
  await expect(page.getByRole('dialog', { name: 'Configure machine' })).toHaveCount(0)
  await expect(page.getByRole('dialog', { name: 'Retire the previous Firecracker VM runtime?', exact: true })).toHaveCount(0)
  const native = await enroll(code!, {
    ...machine,
    backend: 'native',
    kvm: false,
  })

  // The new runtime is configured and offered agents first, then the previous node can be retired.
  const configure = page.getByRole('dialog', { name: 'Configure machine' })
  await expect(configure).toBeVisible({ timeout: 20000 })
  const callers = await workspace.api('/api/nodes/native-callers')
  await configure.getByLabel(callers[0].email, { exact: true }).check()
  await configure.getByLabel('Enable native execution').check()
  await configure.getByRole('button', { name: 'Save', exact: true }).click()
  const grant = page.getByRole('dialog', { name: 'Who can use “Workstation”?' })
  await grant.getByRole('button', { name: 'Later', exact: true }).click()
  const retire = page.getByRole('dialog', { name: 'Retire the previous Firecracker VM runtime?', exact: true })
  await expect(retire.getByText('Workstation is ready. Revoke its previous Firecracker VM runtime to finish the switch.', { exact: true })).toBeVisible()
  await retire.getByRole('button', { name: 'About Finishing the switch', exact: true }).click()
  await expect(retire.getByText('it loses access to the master, and agents lose their permission to use it')).toBeVisible()
  await page.keyboard.press('Escape')
  await expect(retire).toContainText('Agents allowed on the previous runtime: Main agent.')
  await expect(retire).toContainText('Conversations fixed to or preferring the previous runtime return to automatic placement.')
  await expect(retire.getByLabel('Previous runtime uninstall command')).toContainText('sudo docker rm -f cairn-execution-node')
  await expect(retire).toContainText('The working files of every conversation on the previous runtime will be lost. Their history, attachments and artifacts are kept.')
  await page.screenshot({ path: 'test-results/node-switch-retire.png' })
  const revoking = page.waitForRequest(request => request.method() === 'POST' && new URL(request.url()).pathname.endsWith(`/nodes/${vm}/revoke`))
  await retire.getByRole('button', { name: 'Revoke previous runtime', exact: true }).click()
  expect((await revoking).postDataJSON()).toEqual({ nodeId: vm, releasePlacements: true, discardWorkingFiles: true })
  await expect(retire).toHaveCount(0)
  await expect(page.getByText('Workstation revoked; 1 conversation returns to automatic placement')).toBeVisible()
  const nodes = await workspace.api('/api/nodes')
  expect(nodes.find((node: { id: string }) => node.id === vm).revoked).toBe(true)
  expect(nodes.find((node: { id: string }) => node.id === native).capabilities.backend).toBe('native')
  expect((await workspace.api(`/api/nodes/placement/${chat.id}`)).pinnedNodeId).toBeNull()
})

for (const { automatic, expired } of [{ automatic: false, expired: false }, { automatic: true, expired: false }, { automatic: false, expired: true }]) {
  test(`existing conversation explicitly confirms backend migration and follows its progress (${expired ? 'expired' : automatic ? 'automatic' : 'fixed'})`, async ({ page, workspace }) => {
    test.setTimeout(60000)
    await useRelayForHttpMocks(page)
    // Earlier enrollment journeys may change Main's backend or allowed nodes.
    const agent = workspace.service.agent({ name: 'Migration source', provider: 'codex' })
    const chat = await workspace.api('/api/chats', 'POST', { agentId: agent.id })
    await workspace.api(`/api/chats/${chat.id}/messages`, 'POST', { id: randomUUID(), text: 'Keep this conversation' })
    await expect.poll(async () => (await workspace.api(`/api/chats/${chat.id}`)).execution?.status, { timeout: 20000 }).toBe('succeeded')
    await page.route('**/nodes/placement/*', route => route.fulfill({ json: { nodes: [{ id: 'native-fixture', name: 'Desktop GPU', capabilities: { backend: 'native' } }], pinnedNodeId: null, preferredNodeId: null } }))
    let phase = 'ready'
    let requestBody: unknown
    await page.route('**/nodes/placement/*/backend-migration', async (route) => {
      if (route.request().method() === 'POST') {
        requestBody = route.request().postDataJSON()
        phase = 'pending'
        await route.fulfill({ json: { status: 'migrating' } })
        return
      }

      await route.fulfill({
        json: {
          chatId: chat.id,
          required: !automatic && phase !== 'complete',
          optional: automatic,
          fromBackend: phase === 'complete' ? 'native' : 'firecracker',
          toBackend: automatic && phase === 'complete' ? 'firecracker' : 'native',
          pending: phase === 'pending',
          environmentExpired: expired,
          nodes: [{ id: 'native-fixture', name: 'Desktop GPU' }],
        },
      })
    })
    await page.goto(workspacePath(`/chats/${chat.id}`))
    await authenticateWorkspace(page)
    await (await openChatDetails(page)).action('Execution machine').click()
    await page.getByRole('button', { name: 'Migrate this conversation…', exact: true }).click()
    const confirm = page.getByRole('dialog', { name: 'Migrate this conversation?', exact: true })
    await expect(confirm).toContainText('fresh engine session')
    if (expired) {
      await expect(confirm).toContainText('new empty environment')
      await expect(confirm).toContainText('attachments and artifacts')
      await expect(confirm).not.toContainText('original environment is retained')
    }
    else {
      await expect(confirm).toContainText('This conversation\'s working files will be lost. Its history, attachments and artifacts are kept.')
      await expect(confirm.getByText('The current turn stops and open questions close.', { exact: true })).toBeVisible()
      await confirm.getByRole('button', { name: 'About Migrating this conversation', exact: true }).click()
      await expect(confirm.getByText('Cairn keeps that wait, its recorded results and queued messages until your next message')).toBeVisible()
      await page.keyboard.press('Escape')
    }

    expect(requestBody).toBeUndefined()
    await page.screenshot({ path: `test-results/backend-migration-confirm-${expired ? 'expired' : automatic ? 'automatic' : 'fixed'}.png` })
    await confirm.getByRole('button', { name: expired ? 'Confirm backend change' : 'Stop and migrate', exact: true }).click()
    await expect(page.getByRole('status').filter({ hasText: 'Migrating to native execution' })).toBeVisible()
    expect(requestBody).toEqual({
      nodeId: 'native-fixture',
      backend: 'native',
      confirm: true,
      ...(!expired && { discardWorkingFiles: true }),
    })
    phase = 'complete'
    await expect(page.getByRole('status').filter({ hasText: 'Execution backend changed' })).toBeVisible()
    if (automatic) {
      await expect(page.getByRole('button', { name: 'Migrate this conversation…', exact: true })).toHaveCount(0)
      await page.getByRole('button', { name: 'Change environment again', exact: true }).click()
      await page.getByRole('button', { name: 'About Change execution backend', exact: true }).click()
      await expect(page.getByText('You can explicitly change this conversation to a Firecracker VM.', { exact: false })).toBeVisible()
    }

    await expect(page).toHaveURL(/\/chats\//)
  })
}

test('previews node administrator powers and keeps failed transitions visibly blocked', async ({ page, workspace: _workspace }) => {
  await useRelayForHttpMocks(page)
  const node: any = {
    id: randomUUID(),
    name: 'Disposable administrator',
    local: false,
    accepting: true,
    status: 'online',
    revoked: false,
    nativeEnabled: true,
    nativeAccounts: ['trusted'],
    tags: [],
    slots: 2,
    occupiedSlots: 2,
    availableSlots: 0,
    executionReady: true,
    agents: [{ id: 'builder', name: 'Builder', allNodes: true }],
    capabilities: {
      os: 'linux',
      arch: 'x86_64',
      backend: 'native',
      kvm: false,
      cpu: 4,
      memoryMiB: 8192,
      diskMiB: 65536,
      diskTotalMiB: 65536,
    },
    limits: { cpu: 2, memoryMiB: 4096, diskMiB: 32768 },
    nativeModeObserved: { mode: 'protected', generation: null, status: 'applied' },
  }
  const requests: any[] = []
  await page.route('**/api/nodes', route => route.fulfill({ json: [node] }))
  await page.route(`**/nodes/${node.id}/native-mode`, async (route) => {
    const change = route.request().postDataJSON()
    requests.push(change)
    if (change.confirm) {
      node.nativeModeRequest = { mode: change.mode, generation: 'g1' }
      node.nativeModeStatus = 'failed'
      // The server keeps the runtime unready until privileges are applied.
      node.executionReady = false
      node.nativeModeObserved = {
        mode: 'protected',
        generation: null,
        status: 'failed',
        error: 'Stop confirmation unavailable',
      }
      return route.fulfill({ json: { kind: 'requested', node } })
    }

    return route.fulfill({
      json: {
        kind: 'preview',
        previewId: 'preview-one',
        preview: {
          mode: change.mode,
          warning: 'Unrestricted passwordless sudo on the real host. Root can read local credentials and alter Cairn. Returning to protected does not clean or restore this machine.',
          interruptions: 'Two conversations and their process descendants stop before restart. Files and history remain.',
          trustedAccounts: ['trusted'],
          agents: [{ id: 'builder', name: 'Builder' }, { id: 'verifier', name: 'Verifier' }],
          conversations: [{ id: 'c1', name: 'First conversation', status: 'running' }, { id: 'c2', name: 'Second conversation', status: 'running' }],
          tasks: [
            { id: 't1', name: 'Nightly build', agentId: 'builder' },
            { id: 't1', name: 'Nightly build', agentId: 'verifier' },
          ],
        },
      },
    })
  })
  await page.goto(workspacePath('/nodes'))
  await authenticateWorkspace(page)
  const row = nodeRow(page, 'Disposable administrator')
  await expect(row).toContainText('Full')
  await expect(row).toContainText('All 2 slots in use')
  const card = await openNode(page, 'Disposable administrator', 'Access')
  await expect(card).toContainText('Native protected')
  await card.getByRole('button', { name: 'Switch to Native administrator', exact: true }).click()
  const review = page.getByRole('dialog', { name: 'Switch Disposable administrator to Native administrator?' })
  await expect(review).toContainText('real host')
  await expect(review).toContainText('First conversation')
  await expect(review).toContainText('Second conversation')
  await expect(review.getByText('Nightly build', { exact: true })).toHaveCount(1)
  expect(requests).toEqual([{ mode: 'administrator', previewId: null, confirm: false }])
  await review.getByRole('button', { name: 'Confirm access and restart managed executions' }).click()
  await expect(review).toHaveCount(0)
  await expect(card).toContainText('Change failed; new placements are blocked')
  await expect(row).toContainText('The privilege change failed')
  // The overview names the cause and leads to the privileges.
  await showSection(card, 'Overview')
  await expect(card.getByRole('list', { name: 'Why Disposable administrator cannot take new work' })).toContainText('The privilege change failed: retry it')
  await card.getByRole('button', { name: 'Open host privileges', exact: true }).click()
  await expect(card.getByRole('heading', { name: 'Native execution' })).toBeFocused()
  await expect(page.getByTestId('fleet-summary')).toContainText('1 needs attention')
  await expect(card).toContainText('Last confirmed: Native protected')
  await expect(card).toContainText('Current privileges are unconfirmed')
  await expect(card).toContainText('Native protected')
  expect(requests[1]).toEqual({ mode: 'administrator', previewId: 'preview-one', confirm: true })
  await card.getByRole('button', { name: 'Switch to Native administrator', exact: true }).click()
  expect(requests.at(-1)).toEqual({ mode: 'administrator', previewId: null, confirm: false })
})

test('the overview links an agent\'s privilege request to its review, and keeps other machines\' errors out', async ({ page, workspace: _workspace }) => {
  await useRelayForHttpMocks(page)
  const machine = (name: string, extra: object) => ({
    id: randomUUID(),
    name,
    revision: 'fixture',
    local: false,
    accepting: true,
    status: 'online',
    revoked: false,
    executionReady: true,
    tags: [],
    systemTags: [],
    slots: 2,
    occupiedSlots: 0,
    availableSlots: 2,
    agents: [{ id: 'builder', name: 'Builder', allNodes: false }],
    exclusiveAgents: [],
    staleDisks: { count: 0, diskMiB: 0 },
    storage: {
      reserveMiB: 10240,
      reservePercent: 5,
    },
    limits: { cpu: 2, memoryMiB: 4096, diskMiB: 32768 },
    lastSeen: Date.now(),
    ...extra,
  })
  const requested = machine('Requested host', {
    nativeEnabled: true,
    nativeAccounts: ['trusted'],
    capabilities: {
      os: 'linux',
      arch: 'x86_64',
      backend: 'native',
      kvm: false,
      cpu: 4,
      memoryMiB: 8192,
      diskMiB: 65536,
      diskTotalMiB: 65536,
    },
    nativeModeObserved: { mode: 'protected', generation: null, status: 'applied' },
    nativeModeProposal: { previewId: 'proposal', mode: 'administrator', status: 'pending' },
  })
  const other = machine('Other host', {
    capabilities: {
      os: 'linux',
      arch: 'x86_64',
      backend: 'firecracker',
      kvm: true,
      cpu: 4,
      memoryMiB: 8192,
      diskMiB: 65536,
      diskTotalMiB: 65536,
    },
    staleDisks: { count: 1, diskMiB: 1024 },
  })
  await page.route('**/api/nodes', route => route.fulfill({ json: [requested, other] }))
  await page.route('**/api/nodes/native-callers', route => route.fulfill({ json: [] }))
  await page.route(`**/api/nodes/${other.id}/stale-disks/delete`, route => route.fulfill({ status: 503, json: { error: 'Other host is unreachable.' } }))
  await page.goto(workspacePath('/nodes'))
  await authenticateWorkspace(page)

  // A pending request needs the owner, even on a machine that otherwise takes work.
  await expect(nodeRow(page, 'Requested host')).toContainText('An agent requested Native administrator')
  await expect(page.getByTestId('fleet-summary')).toContainText('1 needs attention')
  const panel = await openNode(page, 'Requested host')
  await panel.getByRole('button', { name: 'Review the request', exact: true }).click()
  await expect(panel.getByRole('heading', { name: 'Native execution' })).toBeFocused()
  await expect(panel.getByRole('button', { name: 'Review requested mode', exact: true })).toBeVisible()
  await page.keyboard.press('Escape')
  await expect(panel).toHaveCount(0)

  // A failed action on one machine is reported in its own panel only.
  const failing = await openNode(page, 'Other host', 'Storage')
  await failing.getByRole('button', { name: 'Free old disks', exact: true }).click()
  const cleaning = page.getByRole('dialog', { name: 'Free old disks on Other host' })
  await cleaning.getByRole('button', { name: 'Delete 1 GiB', exact: true }).click()
  await expect(cleaning.getByRole('alert')).toContainText('Other host is unreachable.')
  await cleaning.getByRole('button', { name: 'Close dialog', exact: true }).click()
  await expect(failing.getByRole('alert')).toContainText('Other host is unreachable.')
  await page.keyboard.press('Escape')
  await nodeButton(page, 'Requested host').click()
  const unrelated = page.getByRole('dialog', { name: /^Requested host/ })
  await expect(unrelated).toBeVisible()
  await expect(unrelated.getByRole('alert')).toHaveCount(0)
  // The page still names the failed machine; reopening that machine starts clean.
  await page.keyboard.press('Escape')
  await expect(unrelated).toHaveCount(0)
  await expect(page.getByRole('alert').filter({ hasText: 'Other host: Other host is unreachable.' })).toBeVisible()
  const reopened = await openNode(page, 'Other host')
  await expect(reopened.getByRole('alert')).toHaveCount(0)
})

test('a silent built-in runner needs attention, and cards open and return focus from the keyboard', async ({ page, workspace: _workspace }) => {
  await useRelayForHttpMocks(page)
  const base = {
    revision: 'fixture',
    accepting: true,
    revoked: false,
    executionReady: true,
    tags: [],
    systemTags: [],
    slots: 2,
    occupiedSlots: 0,
    availableSlots: 2,
    agents: [{ id: 'builder', name: 'Builder', allNodes: true }],
    exclusiveAgents: [],
    staleDisks: { count: 0, diskMiB: 0 },
    storage: {
      reserveMiB: 10240,
      reservePercent: 5,
    },
    limits: { cpu: 2, memoryMiB: 4096, diskMiB: 32768 },
    capabilities: {
      os: 'linux',
      arch: 'x86_64',
      backend: 'firecracker',
      kvm: true,
      cpu: 4,
      memoryMiB: 8192,
      diskMiB: 65536,
      diskTotalMiB: 65536,
    },
  }
  // Server time comes from the online machine: the device clock does not matter.
  const server = Date.now() - 3_600_000
  const nodes = [
    {
      ...base,
      usage: { memoryMiB: 1024, diskMiB: 28672 },
      id: '00000000-0000-4000-8000-000000000002',
      name: 'This server',
      local: true,
      status: 'local',
      lastSeen: server - 5 * 60_000,
    },
    {
      ...base,
      usage: { memoryMiB: 1024, diskMiB: 28672 },
      id: randomUUID(),
      name: 'Online host',
      local: false,
      status: 'online',
      lastSeen: server,
    },
  ]
  await page.route('**/api/nodes', route => route.fulfill({ json: nodes }))
  await page.goto(workspacePath('/nodes'))
  await authenticateWorkspace(page)

  const runner = nodeRow(page, 'This server (built-in runner)')
  await expect(runner).toContainText('Needs attention')
  await expect(runner).toContainText('The built-in runner\'s last usable report was 5 min ago: check that it is running')
  await expect(page.getByTestId('fleet-summary')).toContainText('1 of 2 connected')

  const row = nodeRow(page, 'Online host')
  // A larger text size keeps the state beside or under the name, never over it.
  await page.setViewportSize({ width: 1360, height: 844 })
  const machines = page.getByRole('list', { name: 'Machines', exact: true })
  for (const [fontSize, width] of [[12, 320], [20, 320], [20, 790]] as const) {
    await machines.evaluate((element, dimensions) => {
      document.documentElement.style.fontSize = `${dimensions.fontSize}px`
      element.style.maxWidth = `${dimensions.width}px`
    }, { fontSize, width })
    const badge = (await runner.locator('.node-health').boundingBox())!
    const name = (await runner.getByText('This server', { exact: true }).boundingBox())!
    expect(name.x + name.width <= badge.x || name.y + name.height <= badge.y).toBe(true)
    expect(name.width).toBeGreaterThan(100)
  }

  await machines.evaluate((element) => {
    document.documentElement.style.removeProperty('font-size')
    element.style.removeProperty('max-width')
  })

  for (const width of [1280, 800, 390, 320]) {
    await page.setViewportSize({ width, height: 844 })
    // What a silent machine last measured is not shown as what happens now; who may run there still is.
    await expect(runner.locator('[role="progressbar"]')).toHaveCount(0)
    await expect(runner.getByText('1 agent', { exact: true })).toBeVisible()
    await expect(row.getByText('1 GiB of 4 GiB')).toBeVisible()
    await expect(row.getByText('28 GiB of 32 GiB')).toBeVisible()
    await expect(row.getByText('VM', { exact: true })).toBeVisible()
    expect(await row.evaluate(element => element.scrollWidth - element.clientWidth)).toBeLessThanOrEqual(1)
    expect(await row.evaluate(element => element.closest('main')!.scrollWidth - element.closest('main')!.clientWidth)).toBeLessThanOrEqual(1)
    if (width === 390)
      await page.screenshot({ path: 'test-results/node-fleet.png' })
  }

  const open = nodeButton(page, 'Online host')
  await open.focus()
  await page.keyboard.press('Enter')
  const panel = page.getByRole('dialog', { name: /^Online host/ })
  await expect(panel).toBeVisible()
  await page.keyboard.press('Escape')
  await expect(panel).toHaveCount(0)
  await expect(open).toBeFocused()
})

test('trusted people read more slowly than the machines still arrive', async ({ page, workspace: _workspace }) => {
  await useRelayForHttpMocks(page)
  const machine = {
    id: randomUUID(),
    name: 'Studio',
    revision: 'fixture',
    local: false,
    accepting: true,
    revoked: false,
    status: 'online',
    executionReady: true,
    tags: [],
    systemTags: [],
    slots: 2,
    occupiedSlots: 0,
    availableSlots: 2,
    agents: [],
    exclusiveAgents: [],
    staleDisks: { count: 0, diskMiB: 0 },
    storage: { reserveMiB: 10240, reservePercent: 5 },
    limits: { cpu: 2, memoryMiB: 4096, diskMiB: 32768 },
    nativeEnabled: true,
    nativeAccounts: [],
    capabilities: {
      os: 'linux',
      arch: 'x86_64',
      backend: 'native',
      kvm: false,
      cpu: 4,
      memoryMiB: 8192,
      diskMiB: 65536,
      diskTotalMiB: 65536,
    },
    lastSeen: Date.now(),
  }
  const slow = Promise.withResolvers<string>()
  const newer = Promise.withResolvers<string>()
  const pending = Promise.withResolvers<string>()
  const answers = [slow.promise, newer.promise]
  let listings = 0
  let reads = 0
  await page.clock.install()
  await page.route('**/api/nodes', (route) => {
    listings++
    return route.fulfill({ json: [{ ...machine, name: `Studio ${listings}` }] })
  })
  await page.route('**/api/nodes/native-callers', async (route) => {
    const email = await (answers[reads++] ?? pending.promise)
    await route.fulfill({ json: [{ id: randomUUID(), email }] })
  })

  try {
    await page.goto(workspacePath('/nodes'))
    await authenticateWorkspace(page)
    await expect.poll(() => reads).toBe(1)
    for (const poll of [2, 3]) {
      await page.clock.fastForward(10_000)
      await expect(nodeRow(page, `Studio ${poll}`)).toBeVisible()
      await expect.poll(() => reads).toBe(poll)
    }

    // The first answer comes after two newer listings, and still names the people.
    const panel = await openNode(page, 'Studio 3', 'Settings')
    await panel.getByRole('button', { name: 'Configure', exact: true }).click()
    const dialog = page.getByRole('dialog', { name: 'Configure machine' })
    await expect(dialog).toContainText('No current people are available.')
    slow.resolve('first@example.test')
    await expect(dialog.getByLabel('first@example.test', { exact: true })).toBeVisible()
    newer.resolve('second@example.test')
    await expect(dialog.getByLabel('second@example.test', { exact: true })).toBeVisible()
  }
  finally {
    for (const answer of [slow, newer, pending])
      answer.resolve('later@example.test')
    await page.unrouteAll({ behavior: 'wait' })
  }
})

test('slow listings still show the machines, and an older answer never replaces a newer one', async ({ page, workspace: _workspace }) => {
  await useRelayForHttpMocks(page)
  const machine = {
    id: randomUUID(),
    name: 'Slow host',
    revision: 'fixture',
    local: false,
    accepting: true,
    revoked: false,
    status: 'online',
    executionReady: true,
    tags: [],
    systemTags: [],
    slots: 2,
    occupiedSlots: 0,
    availableSlots: 2,
    agents: [{ id: 'builder', name: 'Builder', allNodes: true }],
    exclusiveAgents: [],
    staleDisks: { count: 0, diskMiB: 0 },
    storage: {
      reserveMiB: 10240,
      reservePercent: 5,
    },
    limits: { cpu: 2, memoryMiB: 4096, diskMiB: 32768 },
    capabilities: {
      os: 'linux',
      arch: 'x86_64',
      backend: 'firecracker',
      kvm: true,
      cpu: 4,
      memoryMiB: 8192,
      diskMiB: 65536,
      diskTotalMiB: 65536,
    },
    lastSeen: Date.now(),
  }

  await page.clock.install()
  const first = Promise.withResolvers<string>()
  const second = Promise.withResolvers<string>()
  const third = Promise.withResolvers<string>()
  const later = Promise.withResolvers<string>()
  const answers = [first.promise, second.promise, third.promise, Promise.resolve('Latest host')]
  let listings = 0
  await page.route('**/api/nodes', async (route) => {
    const answer = answers[listings++] ?? later.promise
    const name = await answer
    await route.fulfill({ json: [{ ...machine, name }] })
  })

  async function nextPoll(expected: number) {
    await page.clock.fastForward(10_000)
    await expect.poll(() => listings).toBe(expected)
  }

  try {
    await page.goto(workspacePath('/nodes'))
    await authenticateWorkspace(page)
    await expect.poll(() => listings).toBe(1)

    // Each slow answer must still render while the next poll is pending.
    await nextPoll(2)
    first.resolve('Slow host')
    await expect(nodeRow(page, 'Slow host')).toBeVisible()

    await nextPoll(3)
    second.resolve('Updated host')
    await expect(nodeRow(page, 'Updated host')).toBeVisible()

    // Wait for the fourth answer to render before delivering the older third.
    await nextPoll(4)
    await expect(nodeRow(page, 'Latest host')).toBeVisible()

    const oldResponse = page.waitForResponse('**/api/nodes')
    third.resolve('Old answer')
    const response = await oldResponse
    expect(await response.finished()).toBeNull()
    // Let the browser render any stale update before checking the unchanged row.
    await page.evaluate(() => new Promise<void>(resolve => requestAnimationFrame(() => requestAnimationFrame(() => resolve()))))

    // Later polls cannot mask a stale overwrite. Release them before route teardown.
    await nextPoll(5)
    await expect(nodeRow(page, 'Old answer')).toHaveCount(0)
    await expect(nodeRow(page, 'Latest host')).toBeVisible()
  }
  finally {
    for (const pending of [first, second, third, later])
      pending.resolve('Slow host')
  }
})

test('a failed refresh is reported on the page and in the panel, then clears', async ({ page, workspace: _workspace }) => {
  await useRelayForHttpMocks(page)
  const machine = {
    id: randomUUID(),
    name: 'Refreshed host',
    revision: 'fixture',
    local: false,
    accepting: true,
    revoked: false,
    status: 'online',
    executionReady: true,
    tags: [],
    systemTags: [],
    slots: 2,
    occupiedSlots: 0,
    availableSlots: 2,
    agents: [{ id: 'builder', name: 'Builder', allNodes: true }],
    exclusiveAgents: [],
    staleDisks: { count: 1, diskMiB: 2048 },
    storage: {
      reserveMiB: 10240,
      reservePercent: 5,
    },
    limits: { cpu: 2, memoryMiB: 4096, diskMiB: 32768 },
    capabilities: {
      os: 'linux',
      arch: 'x86_64',
      backend: 'firecracker',
      kvm: true,
      cpu: 4,
      memoryMiB: 8192,
      diskMiB: 65536,
      diskTotalMiB: 65536,
    },
    lastSeen: Date.now(),
  }

  await page.clock.install()
  let failing = false
  await page.route('**/api/nodes', route => failing
    ? route.fulfill({ status: 503, json: { error: 'The manager is restarting.' } })
    : route.fulfill({ json: [{ ...machine, lastSeen: Date.now() }] }))
  await page.goto(workspacePath('/nodes'))
  await authenticateWorkspace(page)
  const panel = await openNode(page, 'Refreshed host')
  // Old disks are pointed out on the overview.
  await panel.getByRole('button', { name: 'Open storage', exact: true }).click()
  await expect(panel.getByRole('heading', { name: 'Storage settings' })).toBeFocused()
  await expect(panel.getByRole('button', { name: 'Free old disks', exact: true })).toBeVisible()

  const warning = panel.getByRole('status').filter({ hasText: 'figures may be out of date' })
  failing = true
  await page.clock.fastForward(10_000)
  await expect(warning).toContainText('The manager is restarting.')
  await expect(panel.getByRole('alert')).toHaveCount(0)
  await expect(page.getByRole('alert', { includeHidden: true })).toContainText('The manager is restarting.')

  failing = false
  await page.clock.fastForward(10_000)
  await expect(warning).toHaveCount(0)
  await page.keyboard.press('Escape')
  await expect(panel).toHaveCount(0)
  await expect(page.getByRole('alert')).toHaveCount(0)
})

test('machines keep their place, and a card that moves does not pull the page to it', async ({ page }) => {
  // It waits for several refreshes of the list, ten seconds apart.
  test.slow()
  await useRelayForHttpMocks(page)
  const names = ['Attic', 'Basement', 'Cellar', 'Den', 'Garage', 'Hall', 'Kitchen', 'Loft']
  const machines = names.map(name => ({
    id: randomUUID(),
    name,
    revision: 'fixture',
    local: false,
    accepting: true,
    revoked: false,
    status: 'online',
    executionReady: true,
    tags: [],
    systemTags: [],
    slots: 4,
    occupiedSlots: 0,
    occupiedBy: [],
    availableSlots: 4,
    agents: [],
    exclusiveAgents: [],
    staleDisks: { count: 0, diskMiB: 0 },
    storage: { reserveMiB: 10240, reservePercent: 5 },
    limits: { cpu: 2, memoryMiB: 4096, diskMiB: 32768 },
    capabilities: {
      os: 'linux',
      arch: 'x86_64',
      backend: 'firecracker',
      kvm: true,
      cpu: 4,
      memoryMiB: 8192,
      diskMiB: 65536,
      diskTotalMiB: 65536,
    },
  }))
  const shown = () => page.getByTestId('machine-card').getByRole('heading').evaluateAll(headings => headings.map(heading => heading.querySelector('button span')!.textContent))
  await page.route('**/api/nodes', route => route.fulfill({ json: machines.map(machine => ({ ...machine, lastSeen: Date.now() })) }))
  await page.goto(workspacePath('/nodes'))
  await authenticateWorkspace(page)
  await expect.poll(shown).toEqual(names)

  await nodeButton(page, 'Attic').focus()
  const scroller = page.locator('main .page')
  await scroller.evaluate(element => element.scrollTo(0, element.scrollHeight))
  const top = await scroller.evaluate(element => element.scrollTop)
  expect(top).toBeGreaterThan(200)

  // The server lists the machine that reported last first.
  machines.reverse()
  const refreshed = () => page.waitForResponse(reply => new URL(reply.url()).pathname.endsWith('/nodes') && reply.request().method() === 'GET', { timeout: 15000 })
  await refreshed()
  await refreshed()
  expect(await shown()).toEqual(names)
  await expect(nodeButton(page, 'Attic')).toBeFocused()

  // Renamed elsewhere, it moves below two others, still above what is on screen: the keyboard follows it, the page stays.
  machines.at(-1)!.name = 'Crypt'
  await expect.poll(shown, { timeout: 15000 }).toEqual(['Basement', 'Cellar', 'Crypt', 'Den', 'Garage', 'Hall', 'Kitchen', 'Loft'])
  await expect(nodeButton(page, 'Crypt')).toBeFocused()
  expect(await scroller.evaluate(element => element.scrollTop)).toBe(top)
})

test('a machine names the conversations on its slots and opens them', async ({ page, workspace }) => {
  // It waits for several refreshes of the list, ten seconds apart.
  test.slow()
  await useRelayForHttpMocks(page)
  const chat = await workspace.api('/api/chats', 'POST', {})
  await workspace.api(`/api/chats/${chat.id}`, 'PUT', { chatId: chat.id, title: 'Rebuild the search index of the documentation and check every language it covers', revision: chat.revision })
  const machine = {
    id: randomUUID(),
    name: 'Busy host',
    revision: 'fixture',
    local: false,
    accepting: true,
    revoked: false,
    status: 'online',
    executionReady: true,
    tags: [],
    systemTags: [],
    slots: 4,
    occupiedSlots: 2,
    // One of them is no longer in this person's list.
    occupiedBy: [chat.id, randomUUID()] as string[] | null,
    availableSlots: 2,
    usage: { cpu: 1, memoryMiB: 1024, diskMiB: 4096 },
    agents: [{ id: 'builder', name: 'Builder', allNodes: true }],
    exclusiveAgents: [],
    staleDisks: { count: 2, diskMiB: 2048 },
    storage: { reserveMiB: 10240, reservePercent: 5 },
    limits: { cpu: 2, memoryMiB: 4096, diskMiB: 32768 },
    capabilities: {
      os: 'linux',
      arch: 'x86_64',
      backend: 'firecracker',
      kvm: true,
      cpu: 4,
      memoryMiB: 8192,
      diskMiB: 65536,
      diskTotalMiB: 65536,
    },
  }
  await page.route('**/api/nodes', route => route.fulfill({ json: [{ ...machine, lastSeen: Date.now() }] }))
  await page.goto(workspacePath('/nodes'))
  await authenticateWorkspace(page)

  const card = nodeRow(page, 'Busy host')
  const conversation = card.getByRole('link', { name: /Rebuild the search index/ })
  await expect(conversation).toBeVisible()
  await expect(card).toContainText('1 more in use')
  await expect(card).toContainText('2 of 4 slots free')

  // A long title and the state read after it stay inside the card.
  const viewport = page.viewportSize()!
  await expect(conversation).toHaveAccessibleName(/language it covers ?, Not started$/)
  await page.setViewportSize({ width: 320, height: 844 })
  expect(await card.evaluate(element => [...document.querySelectorAll('main, main .page')].concat(element).map(box => box.scrollWidth - box.clientWidth))).toEqual([0, 0, 0])
  await page.setViewportSize(viewport)

  // Everything else on the card opens the machine, even what slides under the pointer.
  await card.hover()
  await page.waitForTimeout(250)
  expect(await card.evaluate((element) => {
    const opener = element.querySelector('button')!
    return [...element.querySelectorAll('*')].filter(child => child.getClientRects().length && !child.closest('a, button')).flatMap((child) => {
      const box = child.getBoundingClientRect()
      const hit = document.elementFromPoint(box.x + box.width / 2, box.y + box.height / 2)
      return hit === opener || opener.contains(hit) || hit?.closest('a, button') ? [] : [child.outerHTML.slice(0, 120)]
    })
  })).toEqual([])

  // Its own controls stay above the button that fills the card.
  await card.getByRole('button', { name: 'Free 2 GiB on Busy host' }).click()
  const cleaning = page.getByRole('dialog', { name: 'Free old disks on Busy host' })
  await expect(cleaning).toBeVisible()
  await page.keyboard.press('Escape')
  await expect(cleaning).toHaveCount(0)
  await expect(page.getByRole('dialog')).toHaveCount(0)

  // The list may drop the button before the cleanup ends: the keyboard stays on this machine.
  let pending = 2
  await page.route('**/api/nodes/*/stale-disks/*', (route) => {
    machine.staleDisks = { count: 0, diskMiB: 0 }
    const operationId = route.request().postDataJSON()?.operationId ?? new URL(route.request().url()).pathname.split('/').at(-1)
    return route.fulfill({
      json: {
        operationId,
        total: 2,
        pending,
        retrying: 0,
        freed: 2 - pending,
        freedMiB: pending ? 0 : 2048,
        failed: 0,
      },
    })
  })
  await card.getByRole('button', { name: 'Free 2 GiB on Busy host' }).press('Enter')
  await cleaning.getByRole('button', { name: 'Delete 2 GiB', exact: true }).click()
  await expect(card.locator('button', { hasText: /^\s*Free/ })).toHaveCount(0, { timeout: 15000 })
  await expect(cleaning).toBeVisible()
  pending = 0
  await expect(cleaning).toHaveCount(0, { timeout: 10000 })
  await expect(nodeButton(page, 'Busy host')).toBeFocused()

  const panel = await openNode(page, 'Busy host')
  await expect(panel.getByRole('region', { name: 'On its slots' }).getByRole('link', { name: /Rebuild the search index/ })).toBeVisible()
  await page.keyboard.press('Escape')
  await expect(panel).toHaveCount(0)

  // An installation that does not say which conversations hold the slots still counts them.
  await conversation.focus()
  machine.occupiedBy = null
  await expect(card).toContainText('2 in use', { timeout: 15000 })
  await expect(conversation).toHaveCount(0)
  await expect(nodeButton(page, 'Busy host')).toBeFocused()

  machine.occupiedBy = [chat.id]
  await expect(conversation).toBeVisible({ timeout: 15000 })
  await conversation.click()
  await expect(page).toHaveURL(new RegExp(`/chats/(${chat.id}|${chat.slug})$`))
})
