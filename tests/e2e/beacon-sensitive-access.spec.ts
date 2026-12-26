import type { Page } from '@playwright/test'
import { createHash, randomUUID } from 'node:crypto'
import { join } from 'node:path'
import process from 'node:process'
import { test as base, expect } from '@playwright/test'
import { beaconRelayFixture, executeBeaconSql, expireAccountProof } from './beacon-relay-fixture'
import { useRelayForHttpMocks } from './fixtures'

type InstallationFixture = Awaited<ReturnType<typeof beaconRelayFixture>> & { email: string, installationId: string, databaseUrl: string }

const test = base.extend<{ installation: InstallationFixture }>({
  installation: async ({ page }, use) => {
    // journeys-beacon-notifications runs concurrently on 4394.
    const fixture = await beaconRelayFixture(4393)
    const { root, url, messages } = fixture
    const schema = `sensitive_${randomUUID().replaceAll('-', '')}`
    const database = new URL(process.env.CAIRN_BEACON_TEST_DATABASE_URL!)
    executeBeaconSql(database, `CREATE SCHEMA ${schema}`)
    database.searchParams.set('options', `-csearch_path=${schema}`)
    const beacon = fixture.beacon(database.toString())
    try {
      // Another process answering on this port must not stand in for this Beacon.
      await fixture.waitForBeacon(beacon, 7000)
      const email = `sensitive-${Date.now()}@example.test`
      await page.goto(url)
      await page.getByLabel('Email address').fill(email)
      await page.getByRole('button', { name: 'Send code', exact: true }).click()
      await expect.poll(() => messages.length).toBe(1)
      await page.getByLabel('Email code').fill(messages[0]!.match(/\b\d{8}\b/)![0])
      await page.getByRole('button', { name: 'Sign in', exact: true }).click()
      await page.getByRole('button', { name: 'Add an installation', exact: true }).click()
      const code = await page.getByLabel('Installation claim code').inputValue()
      fixture.start('target/debug/cairn', {
        DATA_DIR: join(root, 'data'),
        AGENT_HOME: join(root, 'home'),
        WORKSPACE_ROOTS: root,
        NODE_ENV: 'test',
        WORKER_ENABLED: 'false',
        PORT: '0',
        CAIRN_BEACON_ORIGIN: url,
        CAIRN_INSTALLATION_CLAIM_CODE: code,
        CAIRN_INSTALLATION_NAME: 'Security installation',
      })
      await expect(async () => {
        await page.getByRole('button', { name: 'Refresh installations', exact: true }).click()
        await expect(page).toHaveURL(/\/installations\/[^/]+\/$/)
      }).toPass()
      const account = await (await page.request.get(`${url}/api/account/session`)).json()
      const installationKey = new URL(page.url()).pathname.split('/')[2]!
      await use({
        ...fixture,
        email,
        databaseUrl: database.toString(),
        installationId: account.installations.find((item: { id: string, slug: string }) => item.id === installationKey || item.slug === installationKey)!.id,
      })
    }
    finally {
      await fixture.close()
      executeBeaconSql(new URL(process.env.CAIRN_BEACON_TEST_DATABASE_URL!), `DROP SCHEMA ${schema} CASCADE`)
    }
  },
})

test.describe.configure({ timeout: 120000 })

function expireProof(installation: InstallationFixture) {
  expireAccountProof(new URL(installation.databaseUrl), installation.email)
}

async function confirmIdentity(page: Page, installation: InstallationFixture, confirm = page.getByRole('button', { name: 'Confirm identity', exact: true })) {
  await expect(confirm).toBeVisible()
  await confirm.click()
  const previousEmails = installation.messages.length
  await page.getByRole('button', { name: 'Send confirmation code', exact: true }).click()
  await expect.poll(() => installation.messages.slice(previousEmails).find(message => /\b\d{8}\b/.test(message))).toBeTruthy()
  const proof = installation.messages.slice(previousEmails).find(message => /\b\d{8}\b/.test(message))!
  await page.getByLabel('Confirmation code').fill(proof.match(/\b\d{8}\b/)![0])
  await page.getByRole('button', { name: 'Verify confirmation code', exact: true }).click()
}

test('personal token confirmation preserves its name and permissions without creating automatically', async ({ page, installation }) => {
  const { url, installationId } = installation
  await useRelayForHttpMocks(page)
  await page.goto(`${url}/installations/${installationId}/settings/installation`)
  await page.getByRole('button', { name: 'New token', exact: true }).click()
  const dialog = page.getByRole('dialog')
  await dialog.getByLabel('Name', { exact: true }).fill('Confirmed personal client')
  await dialog.getByLabel('Start and cancel configured tasks').check()
  expireProof(installation)
  await dialog.getByRole('button', { name: 'Create token', exact: true }).click()
  await expect(dialog.getByRole('alert')).toContainText('Confirm your identity')
  await expect(dialog.getByRole('button', { name: 'Create token', exact: true })).toBeFocused()
  const confirm = dialog.getByRole('button', { name: 'Confirm identity', exact: true })
  await confirm.click()
  await expect(dialog.getByRole('button', { name: 'Send confirmation code', exact: true })).toBeVisible()
  await expect(dialog.getByRole('heading', { name: 'Confirm identity', exact: true })).toBeFocused()
  await dialog.getByRole('button', { name: 'Back to access token', exact: true }).click()
  await expect(confirm).toBeFocused()
  await confirmIdentity(page, installation, confirm)
  await expect(dialog.getByLabel('Name', { exact: true })).toHaveValue('Confirmed personal client')
  await expect(dialog.getByLabel('Start and cancel configured tasks')).toBeChecked()
  await expect(dialog).not.toContainText('Shown once. Store it securely.')
  const grants = await (await page.request.get(`${url}/api/installations/${installationId}/tokens`)).json()
  expect(grants).toEqual([])
  // The list behind reads itself again: the token can be put away before it answers.
  let answer = () => {}
  const held = new Promise<void>(resolve => answer = resolve)
  await page.route('**/tokens', async (route) => {
    if (route.request().method() === 'GET')
      await held
    await route.fallback()
  })
  await dialog.getByRole('button', { name: 'Create token', exact: true }).click()
  await expect(dialog).toContainText('Shown once. Store it securely.')
  await dialog.getByRole('button', { name: 'Close dialog', exact: true }).click()
  await expect(dialog).toHaveCount(0)
  answer()
  await expect(page.getByText('Confirmed personal client', { exact: true })).toBeVisible()

  await page.getByRole('button', { name: 'Revoke Confirmed personal client', exact: true }).click()
  await expect(page.getByText('No external clients have access yet.', { exact: true })).toBeVisible()
  await expect(page.getByRole('heading', { name: 'Access tokens and connected apps', exact: true })).toBeFocused()
})

test('MCP confirmation preserves the only installation and waits for explicit consent', async ({ page, installation }) => {
  const { url, installationId } = installation
  const callback = 'http://localhost:9594/callback'
  await page.route(`${callback}**`, route => route.fulfill({ contentType: 'text/html', body: '<p>Authorization received</p>' }))
  const client = await (await page.request.post(`${url}/oauth/register`, {
    data: { client_name: 'Confirmed MCP client', redirect_uris: [callback] },
  })).json()
  const verifier = 'a'.repeat(43)
  const parameters = new URLSearchParams({
    client_id: client.client_id,
    redirect_uri: callback,
    response_type: 'code',
    code_challenge_method: 'S256',
    code_challenge: createHash('sha256').update(verifier).digest('base64url'),
    scope: 'read',
    state: 'preserved-state',
    resource: `${url}/mcp`,
  })
  await page.goto(`${url}/oauth/authorize?${parameters}`)
  const question = page.getByRole('heading', { name: 'Let “Confirmed MCP client” into Security installation?', exact: true })
  await expect(question).toBeVisible()
  await expect(page.getByRole('combobox', { name: 'Installation', exact: true })).toHaveCount(0)
  await expect(page.getByText('Online', { exact: true })).toBeVisible()
  const consentUrl = page.url()
  expect(Object.fromEntries(new URL(consentUrl).searchParams)).toEqual(Object.fromEntries(parameters))
  expireProof(installation)
  await page.getByRole('button', { name: 'Allow access', exact: true }).click()
  await expect(page.getByRole('alert').filter({ hasText: 'Confirm your identity' })).toBeVisible()
  await confirmIdentity(page, installation)
  await expect(question).toBeVisible()
  await expect(page).toHaveURL(consentUrl)
  expect(await (await page.request.get(`${url}/api/installations/${installationId}/tokens`)).json()).toEqual([])
  await page.getByRole('button', { name: 'Allow access', exact: true }).click()
  await expect(page).toHaveURL(/callback\?state=preserved-state&code=/)
  const code = new URL(page.url()).searchParams.get('code')!
  const exchanged = await page.request.post(`${url}/oauth/token`, {
    form: {
      grant_type: 'authorization_code',
      client_id: client.client_id,
      redirect_uri: callback,
      code,
      code_verifier: verifier,
      resource: `${url}/mcp`,
    },
  })
  expect(exchanged.status()).toBe(200)
})

test('an assistant receives only the rights left on', async ({ page, installation }) => {
  const { url } = installation
  const callback = 'http://localhost:9594/callback'
  await page.route(`${callback}**`, route => route.fulfill({ contentType: 'text/html', body: '<p>Authorization received</p>' }))
  const client = await (await page.request.post(`${url}/oauth/register`, {
    data: { client_name: 'Curious client', redirect_uris: [callback] },
  })).json()
  const verifier = 'b'.repeat(43)
  const parameters = new URLSearchParams({
    client_id: client.client_id,
    redirect_uri: callback,
    response_type: 'code',
    code_challenge_method: 'S256',
    code_challenge: createHash('sha256').update(verifier).digest('base64url'),
    scope: 'read run manage',
    state: 'narrowed',
    resource: `${url}/mcp`,
  })
  await page.goto(`${url}/oauth/authorize?${parameters}`)
  const right = (name: string) => page.getByRole('switch', { name: `Allow ${name}`, exact: true })
  for (const name of ['Read', 'Full execution', 'Manage'])
    await expect(right(name)).toBeChecked()

  await right('Full execution').uncheck()
  await page.getByText('Manage', { exact: true }).click()
  await expect(right('Manage')).not.toBeChecked()
  await right('Read').uncheck()
  await expect(page.getByRole('button', { name: 'Choose what to allow', exact: true })).toBeDisabled()
  await right('Read').check()
  await page.getByRole('button', { name: 'Allow the 1 selected', exact: true }).click()

  await expect(page).toHaveURL(/callback\?state=narrowed&code=/)
  const exchanged = await page.request.post(`${url}/oauth/token`, {
    form: {
      grant_type: 'authorization_code',
      client_id: client.client_id,
      redirect_uri: callback,
      code: new URL(page.url()).searchParams.get('code')!,
      code_verifier: verifier,
      resource: `${url}/mcp`,
    },
  })
  expect(exchanged.status()).toBe(200)
  expect((await exchanged.json()).scope).toBe('read')
})

test('confirming identity keeps other devices signed in until explicit revocation', async ({ page, browser, installation }) => {
  const { url, email, messages } = installation
  const otherDevice = await browser.newContext({ userAgent: 'Lost phone browser' })
  try {
    expireProof(installation)
    const other = await otherDevice.newPage()
    await other.goto(url)
    await other.getByLabel('Email address').fill(email)
    const previousEmails = messages.length
    await other.getByRole('button', { name: 'Send code', exact: true }).click()
    await expect.poll(() => messages.length).toBe(previousEmails + 1)
    await other.getByLabel('Email code').fill(messages.at(-1)!.match(/\b\d{8}\b/)![0])
    await other.getByRole('button', { name: 'Sign in', exact: true }).click()
    await expect(other).toHaveURL(/\/installations\/[^/]+\/$/)
    await page.getByRole('button', { name: /^Account(?::|$)/ }).click()
    await page.getByRole('menuitem', { name: 'Account settings', exact: true }).click()
    await expect(page.getByRole('region', { name: 'Account security', exact: true })).toBeVisible()
    await page.getByRole('button', { name: 'Sign out other devices', exact: true }).click()
    await expect(page.getByRole('alert')).toContainText('Confirm your identity')
    await expect(page.getByText('Lost phone browser', { exact: true })).toBeVisible()
    expireProof(installation)
    await confirmIdentity(page, installation, page.getByRole('region', { name: 'Account security', exact: true }).getByRole('button', { name: 'Confirm identity', exact: true }))
    await expect(page.getByRole('heading', { name: 'Where you are signed in' })).toBeVisible()
    await expect(page.getByRole('alert')).toHaveCount(0)
    await expect(page.getByText('Lost phone browser', { exact: true })).toBeVisible()
    await other.reload()
    await expect(other).toHaveURL(/\/installations\/[^/]+\/$/)
    await expect(other.getByRole('region', { name: 'Cairn account' })).toHaveCount(0)
    await page.getByRole('button', { name: 'Sign out other devices', exact: true }).click()
    await expect(page.getByText('Lost phone browser', { exact: true })).toHaveCount(0)
    await expect(page.getByRole('heading', { name: 'Where you are signed in' })).toBeFocused()
    await other.reload()
    await expect(other.getByLabel('Email address')).toBeVisible()
  }
  finally {
    await otherDevice.close()
  }
})
