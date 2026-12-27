import type { Locator, Page, TestInfo } from '@playwright/test'
import type { Workspace } from './fixtures'
import { Buffer } from 'node:buffer'
import { readFile } from 'node:fs/promises'
import path from 'node:path'
import process from 'node:process'
import { crc32 } from 'node:zlib'
import {
  signIn as authenticateWorkspace,
  expect,
  isolatedWorkspaceTest,
  test,
  useRelayForHttpMocks,
  workspacePath,
} from './fixtures'

const manifest = (name: string, description: string) => `---\nname: ${name}\ndescription: ${description}\n---\n\n# ${name}\n\nRun \`scripts/check.sh\` and read references/notes.md.\n`

// Where a skill imported through a plugin's skill source came from, as the installation records it.
function pluginSource(values: Record<string, unknown> = {}) {
  return {
    pluginId: 'github',
    source: 'repository',
    instance: 'work',
    label: 'acme/skills',
    location: { repository: 'acme/skills', ref: 'main' },
    url: 'https://github.com/acme/skills/tree/main/review',
    folder: 'review',
    version: 'a'.repeat(40),
    importedAt: 1,
    modified: false,
    ...values,
  }
}

// A stored (uncompressed) zip: enough for import fixtures without a dependency.
function storedZip(files: Record<string, string>) {
  const local: Buffer[] = []
  const central: Buffer[] = []
  let offset = 0
  for (const [name, value] of Object.entries(files)) {
    const data = Buffer.from(value)
    const fileName = Buffer.from(name)
    const crc = crc32(data)
    const header = Buffer.alloc(30)
    header.writeUInt32LE(0x04034B50, 0)
    header.writeUInt16LE(20, 4)
    header.writeUInt16LE(33, 12)
    header.writeUInt32LE(crc, 14)
    header.writeUInt32LE(data.length, 18)
    header.writeUInt32LE(data.length, 22)
    header.writeUInt16LE(fileName.length, 26)
    local.push(header, fileName, data)

    const entry = Buffer.alloc(46)
    entry.writeUInt32LE(0x02014B50, 0)
    entry.writeUInt16LE(0x0314, 4)
    entry.writeUInt16LE(20, 6)
    entry.writeUInt16LE(33, 14)
    entry.writeUInt32LE(crc, 16)
    entry.writeUInt32LE(data.length, 20)
    entry.writeUInt32LE(data.length, 24)
    entry.writeUInt16LE(fileName.length, 28)
    entry.writeUInt32LE((0o100644 << 16) >>> 0, 38)
    entry.writeUInt32LE(offset, 42)
    central.push(entry, fileName)
    offset += header.length + fileName.length + data.length
  }

  const directory = Buffer.concat(central)
  const end = Buffer.alloc(22)
  end.writeUInt32LE(0x06054B50, 0)
  end.writeUInt16LE(Object.keys(files).length, 8)
  end.writeUInt16LE(Object.keys(files).length, 10)
  end.writeUInt32LE(directory.length, 12)
  end.writeUInt32LE(offset, 16)
  return Buffer.concat([...local, directory, end])
}

// A real PNG drawn by the browser, so previews have something to show.
async function drawLogo(page: Page) {
  const data = await page.evaluate(() => {
    const canvas = document.createElement('canvas')
    canvas.width = 480
    canvas.height = 270
    const context = canvas.getContext('2d')!
    const gradient = context.createLinearGradient(0, 0, 480, 270)
    gradient.addColorStop(0, '#14365a')
    gradient.addColorStop(1, '#e2512f')
    context.fillStyle = gradient
    context.fillRect(0, 0, 480, 270)
    context.fillStyle = '#ffffff'
    context.font = 'bold 56px sans-serif'
    context.fillText('cairn', 150, 150)
    return canvas.toDataURL('image/png').split(',')[1]!
  })
  return Buffer.from(data, 'base64')
}

// Light and dark screenshots; `CAIRN_SKILL_SCREENSHOTS` collects them for review.
async function capture(page: Page, testInfo: TestInfo, name: string) {
  const directory = process.env.CAIRN_SKILL_SCREENSHOTS
  await page.setViewportSize({ width: 1440, height: 900 })
  await page.evaluate(() => document.fonts.ready)
  for (const colorScheme of ['light', 'dark'] as const) {
    await page.emulateMedia({ colorScheme })
    // Let colour transitions settle after switching the scheme.
    await page.waitForTimeout(250)
    const file = `desktop-${name}-${colorScheme}.png`
    await page.screenshot({ path: directory ? path.join(directory, file) : testInfo.outputPath(file), animations: 'disabled' })
  }

  await page.emulateMedia({ colorScheme: 'light' })
}

async function editSkill(page: Page, name: string) {
  const edit = page.getByRole('button', { name: `Edit ${name}`, exact: true })
  const link = page.getByRole('link', { name, exact: true })
  await expect(link.or(edit).first()).toBeVisible()
  if (await link.isVisible())
    await link.click()
  await edit.click()
}

function row(page: Page, filePath: string): Locator {
  return page.locator('[data-tree-row]').and(page.getByRole('button', { name: filePath, exact: true }))
}

async function openFile(page: Page, filePath: string) {
  await row(page, filePath).click()
}

test('builds a multi-file skill, saves one batch and round-trips it through a zip', async ({ page, workspace }, testInfo) => {
  test.setTimeout(120000)
  await useRelayForHttpMocks(page)
  const errors: string[] = []
  page.on('pageerror', error => errors.push(error.message))
  const batches: {
    base: string | null
    changes: {
      op: string
      path?: string
      upload?: string
      encoding?: string
    }[]
  }[] = []
  const uploads: string[] = []
  page.on('request', (request) => {
    const pathname = new URL(request.url()).pathname
    if (request.method() === 'POST' && pathname.endsWith('/skills/global/bundle-demo/bundle'))
      batches.push(request.postDataJSON())
    if (request.method() === 'POST' && pathname.endsWith('/skills/uploads'))
      uploads.push(request.headers()['content-type'] ?? '')
  })

  await authenticateWorkspace(page, '/skills')
  await expect(page.getByRole('heading', { name: 'Skills', exact: true, level: 1 })).toBeVisible()
  const logo = await drawLogo(page)

  // A new skill: SKILL.md, a script, an uploaded image and notes, and a nested reference.
  await page.getByRole('button', { name: 'New skill', exact: true }).click()
  const dialog = page.getByRole('dialog', { name: 'New skill' })
  await page.getByLabel('Skill name').fill('bundle-demo')
  await page.getByLabel('Skill content').fill(manifest('bundle-demo', 'Check a release with a script and references'))

  await page.getByRole('button', { name: 'New file', exact: true }).click()
  await page.getByLabel('New file path').fill('scripts/check.sh')
  await expect(page.getByLabel('Executable script')).toBeChecked()
  await page.getByRole('button', { name: 'Create file', exact: true }).click()
  await expect(page.getByRole('switch', { name: 'Executable' })).toHaveAttribute('aria-checked', 'true')
  await page.getByLabel('Supporting file content').fill('#!/usr/bin/env bash\nset -euo pipefail\n\necho "release checks passed"\n')

  await page.getByLabel('Upload skill files').setInputFiles([
    { name: 'logo.png', mimeType: 'image/png', buffer: logo },
    { name: 'notes.md', mimeType: 'text/markdown', buffer: Buffer.from('# Notes\n\nKeep the changelog short.\n') },
    { name: 'scratch.txt', mimeType: 'text/plain', buffer: Buffer.from('temporary') },
  ])
  await expect(row(page, 'logo.png')).toBeVisible()

  await page.getByRole('button', { name: 'New folder', exact: true }).click()
  await page.getByLabel('Folder name').fill('references/deep')
  await page.getByLabel('First file name').fill('guide.md')
  await page.getByRole('button', { name: 'Create folder', exact: true }).click()
  await page.getByLabel('Supporting file content').fill('# Guide\n\nNested references stay in their folder.\n')

  // Rename with F2, delete with the Delete key: the tree is keyboard driven.
  await row(page, 'notes.md').focus()
  await page.keyboard.press('F2')
  await page.getByLabel('New path', { exact: true }).fill('references/notes.md')
  await page.getByRole('button', { name: 'Rename', exact: true }).click()
  await expect(row(page, 'references/notes.md')).toBeVisible()
  await row(page, 'scratch.txt').focus()
  await page.keyboard.press('Delete')
  await expect(row(page, 'scratch.txt')).toHaveCount(0)

  // Files dropped on a folder land inside it; a shebang makes them executable.
  const dropped = await page.evaluateHandle(() => {
    const transfer = new DataTransfer()
    transfer.items.add(new File(['#!/bin/sh\necho deploy\n'], 'deploy.sh', { type: 'text/x-sh' }))
    return transfer
  })
  const scripts = page.locator('[data-node-path="scripts"]')
  await scripts.dispatchEvent('dragover', { dataTransfer: dropped })
  await expect(page.getByRole('status').filter({ hasText: 'Drop into scripts/' })).toBeVisible()
  await scripts.dispatchEvent('drop', { dataTransfer: dropped })
  await expect(page.getByLabel('Supporting file content')).toHaveValue('#!/bin/sh\necho deploy\n')
  await expect(row(page, 'scripts/deploy.sh')).toBeVisible()

  await page.getByRole('button', { name: 'Save skill', exact: true }).click()
  await expect(page.getByRole('dialog', { name: 'Edit skill' }).getByText('All changes saved')).toBeVisible()
  expect(batches).toHaveLength(1)
  expect(batches[0]!.base).toBeNull()
  expect(batches[0]!.changes.map(change => change.path).sort()).toEqual(['SKILL.md', 'logo.png', 'references/deep/guide.md', 'references/notes.md', 'scripts/check.sh', 'scripts/deploy.sh'])
  // Binaries travel as raw uploads, small text inline.
  expect(batches[0]!.changes.find(change => change.path === 'logo.png')!.upload).toBeTruthy()
  expect(uploads).toEqual(['application/octet-stream'])
  await expect(dialog).toHaveCount(0)

  // Reloading shows exactly what was saved, with modes.
  await page.reload()
  await editSkill(page, 'bundle-demo')
  const editor = page.getByRole('dialog', { name: 'Edit skill' })
  await expect(editor.getByText('6 files')).toBeVisible()
  await openFile(page, 'scripts/check.sh')
  await expect(page.getByLabel('Supporting file content')).toHaveValue(/release checks passed/)
  await expect(page.getByRole('switch', { name: 'Executable' })).toHaveAttribute('aria-checked', 'true')
  await capture(page, testInfo, 'skill-workbench-script')
  await openFile(page, 'logo.png')
  const image = editor.getByRole('img', { name: 'logo.png' })
  await expect(image).toBeVisible()
  await expect.poll(() => image.evaluate(element => (element as HTMLImageElement).naturalWidth)).toBe(480)
  await expect(editor.getByText(/480 × 270 px/)).toBeVisible()
  await capture(page, testInfo, 'skill-workbench-image')

  // A second batch: move the image, drop the nested guide, clear the script's mode.
  await row(page, 'logo.png').focus()
  await page.keyboard.press('F2')
  await page.getByLabel('New path', { exact: true }).fill('assets/logo.png')
  await page.getByRole('button', { name: 'Rename', exact: true }).click()
  await row(page, 'references/deep/guide.md').focus()
  await page.keyboard.press('Delete')
  await expect(editor.getByRole('button', { name: 'Restore references/deep/guide.md' })).toBeVisible()
  await openFile(page, 'scripts/check.sh')
  await page.getByRole('switch', { name: 'Executable' }).click()
  await expect(editor.getByText('3 unsaved changes')).toBeVisible()
  await page.getByRole('button', { name: 'Save skill', exact: true }).click()
  await expect(editor.getByText('All changes saved')).toBeVisible()
  expect(batches).toHaveLength(2)
  expect(batches[1]!.base).toMatch(/\w{16,}/)
  expect(batches[1]!.changes.map(change => change.op).sort()).toEqual(['delete', 'mode', 'move'])
  const saved = await workspace.api('/api/skills/global/bundle-demo/bundle')
  expect(saved.files.map((file: { path: string, executable: boolean }) => `${file.path}:${file.executable}`).sort()).toEqual([
    'SKILL.md:false',
    'assets/logo.png:false',
    'references/notes.md:false',
    'scripts/check.sh:false',
    'scripts/deploy.sh:true',
  ])

  // Export downloads the saved revision as a zip.
  const download = page.waitForEvent('download')
  await editor.getByRole('button', { name: 'Download .zip' }).click()
  const archive = await download
  expect(archive.suggestedFilename()).toBe('bundle-demo.zip')
  const archivePath = testInfo.outputPath('bundle-demo.zip')
  await archive.saveAs(archivePath)
  const zip = await readFile(archivePath)
  expect(zip.subarray(0, 2).toString()).toBe('PK')
  await editor.getByRole('button', { name: 'Close', exact: true }).click()

  // Remove the skill, then import the downloaded archive back.
  await page.getByRole('button', { name: 'More for bundle-demo', exact: true }).click()
  await page.getByRole('menuitem', { name: 'Delete bundle-demo', exact: true }).click()
  await page.getByRole('button', { name: 'Remove skill', exact: true }).click()
  await expect(page.getByRole('link', { name: 'bundle-demo', exact: true })).toHaveCount(0)
  await expect(page.getByRole('heading', { name: 'Skills', exact: true, level: 1 })).toBeFocused()
  await page.getByRole('button', { name: 'Import', exact: true }).click()
  await page.getByLabel('Skill archive').setInputFiles({ name: 'bundle-demo.zip', mimeType: 'application/zip', buffer: zip })
  await page.getByRole('button', { name: 'Import skill', exact: true }).click()
  const imported = page.getByRole('dialog', { name: 'Edit skill' })
  await expect(imported.getByRole('heading', { name: 'bundle-demo' })).toBeVisible()
  for (const filePath of ['SKILL.md', 'assets/logo.png', 'references/notes.md', 'scripts/check.sh', 'scripts/deploy.sh'])
    await expect(row(page, filePath)).toBeAttached()
  await imported.getByRole('button', { name: 'Close', exact: true }).click()
  // Closing the editor leaves the imported skill open to read.
  await expect(page).toHaveURL(/\/skills\/global\/bundle-demo$/)
  await expect(page.getByRole('article', { name: 'bundle-demo' })).toContainText('Run scripts/check.sh and read references/notes.md.')
  await expect(page.getByRole('heading', { name: 'bundle-demo', exact: true })).toHaveCount(1)

  // An archive with several skills asks which one to import, reusing the same upload.
  await page.getByRole('button', { name: 'Import', exact: true }).click()
  await page.getByLabel('Skill archive').setInputFiles({
    name: 'collection.zip',
    mimeType: 'application/zip',
    buffer: storedZip({
      'collection/skills/triage/SKILL.md': manifest('triage', 'Sort incoming issues'),
      'collection/skills/release-notes/SKILL.md': manifest('release-notes', 'Draft release notes'),
      'collection/skills/release-notes/templates/notes.md': '# {{version}}\n',
    }),
  })
  await page.getByRole('button', { name: 'Import skill', exact: true }).click()
  const found = page.getByRole('radiogroup', { name: 'Skill folder' })
  await expect(found.getByRole('radio')).toHaveCount(2)
  await found.getByText('release-notes', { exact: true }).click()
  await capture(page, testInfo, 'skill-import-candidates')
  await page.getByRole('button', { name: 'Import selected skill', exact: true }).click()
  await expect(page.getByRole('dialog', { name: 'Edit skill' }).getByRole('heading', { name: 'release-notes' })).toBeVisible()
  expect(uploads).toHaveLength(3)
  await page.getByRole('dialog', { name: 'Edit skill' }).getByRole('button', { name: 'Close', exact: true }).click()
  await expect(page.getByRole('button', { name: 'Edit release-notes', exact: true })).toBeVisible()
  expect(errors).toEqual([])
})

test('connection feedback preserves the skill footer and a manual save retry', async ({ page, workspace }) => {
  await useRelayForHttpMocks(page)
  await workspace.api('/api/skills/global/reconnect-layout/bundle', 'POST', { base: null, changes: [{ op: 'write', path: 'SKILL.md', content: manifest('reconnect-layout', 'Initial') }] })
  await authenticateWorkspace(page, '/skills')
  await editSkill(page, 'reconnect-layout')
  const editor = page.getByLabel('Skill content')
  const submitted = manifest('reconnect-layout', 'Preserve this edit')
  await editor.fill(submitted)
  let saves = 0
  await page.route(/\/skills\/global\/reconnect-layout\/bundle$/, async (route) => {
    if (route.request().method() !== 'POST')
      return route.continue()
    saves++
    await route.fulfill({ status: 503, json: { error: 'Installation unavailable' } })
  })
  await page.route(/\/overview$/, route => route.fulfill({ status: 503, json: { error: 'Installation unavailable' } }))
  const dialog = page.getByRole('dialog', { name: 'Edit skill', exact: true })
  const save = dialog.getByRole('button', { name: 'Save skill', exact: true })
  await save.click()
  await expect(dialog.getByRole('status').filter({ hasText: /Connection unavailable|Connection lost/ })).toBeVisible()
  await expect(save).toBeEnabled()
  await expect(save).toBeInViewport({ ratio: 1 })
  await expect(dialog.getByRole('button', { name: 'Cancel', exact: true })).toBeInViewport({ ratio: 1 })
  const bounds = await dialog.boundingBox()
  const button = await save.boundingBox()
  expect(button!.y + button!.height).toBeLessThanOrEqual(bounds!.y + bounds!.height)
  await expect(editor).toHaveValue(submitted)
  expect(saves).toBe(1)
  await save.click()
  await expect.poll(() => saves).toBe(2)
})

test('a stale editor reports the conflict and reloads the latest revision', async ({ page, workspace }) => {
  await useRelayForHttpMocks(page)
  await workspace.api('/api/skills/global/conflict-demo/bundle', 'POST', { base: null, changes: [{ op: 'write', path: 'SKILL.md', content: manifest('conflict-demo', 'Two editors') }] })
  await authenticateWorkspace(page, '/skills')
  await editSkill(page, 'conflict-demo')
  await expect(page.getByLabel('Skill content')).toHaveValue(/Two editors/)

  const current = await workspace.api('/api/skills/global/conflict-demo/bundle')
  await workspace.api('/api/skills/global/conflict-demo/bundle', 'POST', { base: current.revision, changes: [{ op: 'write', path: 'NOTES.md', content: 'From elsewhere' }] })
  await page.getByLabel('Skill content').fill(manifest('conflict-demo', 'Mine'))
  await page.getByRole('button', { name: 'Save skill', exact: true }).click()
  await expect(page.getByRole('alert').filter({ hasText: 'This skill changed since you opened it.' })).toBeVisible()

  const reload = Promise.withResolvers<void>()
  await page.route(/\/skills\/global\/conflict-demo\/bundle$/, async (route) => {
    await reload.promise
    await route.continue()
  })
  try {
    await page.getByRole('button', { name: 'Reload', exact: true }).click()
    await expect(page.getByLabel('Skill content')).not.toBeEditable()
    await expect(page.getByRole('button', { name: 'Discard', exact: true })).toBeDisabled()
  }
  finally {
    reload.resolve()
  }

  await expect(row(page, 'NOTES.md')).toBeVisible()
  await openFile(page, 'SKILL.md')
  await expect(page.getByLabel('Skill content')).toHaveValue(/Two editors/)

  // Closing with unsaved edits asks first.
  await page.getByLabel('Skill content').fill(manifest('conflict-demo', 'Unsaved'))
  const discard = page.getByRole('dialog', { name: 'Discard unsaved changes?' })
  for (let asked = 0; asked < 2; asked++) {
    await page.keyboard.press('Escape')
    await expect(discard).toBeVisible()
    await page.keyboard.press('Escape')
    await expect(discard).toHaveCount(0)
  }

  // Asked again and again, the browser closes the editor whatever its page answers: it comes back under the question.
  await page.keyboard.press('Escape')
  await discard.getByRole('button', { name: 'Keep editing', exact: true }).click({ timeout: 5000 })
  await expect(discard).toHaveCount(0)
  await expect(page.getByLabel('Skill content')).toHaveValue(/Unsaved/)

  await page.keyboard.press('Escape')
  await page.getByRole('button', { name: 'Discard changes', exact: true }).click()
  await expect(page.getByRole('dialog')).toHaveCount(0)
})

isolatedWorkspaceTest('a change the installation refuses is not taken for an edit made elsewhere', async ({ page, workspace }) => {
  await useRelayForHttpMocks(page)
  await workspace.api('/api/skills/global/refused-demo/bundle', 'POST', { base: null, changes: [{ op: 'write', path: 'SKILL.md', content: manifest('refused-demo', 'Followed') }] })
  await page.route(/\/skills\/global\/refused-demo\/bundle$/, route => route.request().method() === 'POST'
    ? route.fulfill({ status: 409, json: { error: 'Repository skills are read-only.' } })
    : route.continue())
  await authenticateWorkspace(page, '/skills')
  await editSkill(page, 'refused-demo')
  await page.getByLabel('Skill content').fill(manifest('refused-demo', 'Mine'))
  await page.getByRole('button', { name: 'Save skill', exact: true }).click()
  await expect(page.getByRole('alert')).toContainText('Repository skills are read-only.')
  await expect(page.getByText('This skill changed since you opened it.')).toHaveCount(0)
  await expect(page.getByLabel('Skill content')).toHaveValue(/Mine/)
})

isolatedWorkspaceTest('a new skill that is refused says why', async ({ page, workspace }) => {
  await useRelayForHttpMocks(page)
  await workspace.api('/api/skills/global/taken-demo/bundle', 'POST', { base: null, changes: [{ op: 'write', path: 'SKILL.md', content: manifest('taken-demo', 'First') }] })
  await page.route(/\/skills\/global\/closed-demo\/bundle$/, route => route.fulfill({ status: 409, json: { error: 'Repository skills are read-only.' } }))
  await authenticateWorkspace(page, '/skills')
  await page.getByRole('button', { name: 'New skill', exact: true }).click()
  for (const [name, reason] of [['taken-demo', 'A skill named taken-demo already exists here.'], ['closed-demo', 'Repository skills are read-only.']] as const) {
    await page.getByLabel('Skill name').fill(name)
    await page.getByLabel('Skill content').fill(manifest(name, 'Second'))
    await page.getByRole('button', { name: 'Save skill', exact: true }).click()
    await expect(page.getByRole('alert')).toHaveText(reason)
  }

  await expect(page.getByRole('button', { name: 'Reload', exact: true })).toHaveCount(0)
})

isolatedWorkspaceTest('a refused save whose skill cannot be read again still offers to reload it', async ({ page, workspace }) => {
  await useRelayForHttpMocks(page)
  const path = '/api/skills/global/offline-demo/bundle'
  await workspace.api(path, 'POST', { base: null, changes: [{ op: 'write', path: 'SKILL.md', content: manifest('offline-demo', 'Two editors') }] })
  await authenticateWorkspace(page, '/skills')
  await editSkill(page, 'offline-demo')
  const editor = page.getByLabel('Skill content')
  await expect(editor).toHaveValue(/Two editors/)
  const current = await workspace.api(path)
  await workspace.api(path, 'POST', { base: current.revision, changes: [{ op: 'write', path: 'SKILL.md', content: manifest('offline-demo', 'From elsewhere') }] })
  let asleep = true
  await page.route(/\/skills\/global\/offline-demo\/bundle$/, route => asleep && route.request().method() === 'GET'
    ? route.fulfill({ status: 503, json: { error: 'The disk is asleep.' } })
    : route.continue())

  await editor.fill(manifest('offline-demo', 'Mine'))
  await page.getByRole('button', { name: 'Save skill', exact: true }).click()
  const alert = page.getByRole('alert')
  await expect(alert).toContainText('Reloading discards your unsaved edits here.')
  const reload = page.getByRole('button', { name: 'Reload', exact: true })
  await reload.press('Enter')
  await expect(alert).toContainText('The disk is asleep.')
  await expect(editor).toHaveValue(/Mine/)
  asleep = false
  await reload.press('Enter')
  await expect(editor).toHaveValue(/From elsewhere/)
  await expect(alert).toHaveCount(0)
  await expect(page.getByRole('button', { name: 'Close dialog', exact: true })).toBeFocused()
})

test('a failed or pending skill file read cannot be edited as empty text', async ({ page, workspace }) => {
  await useRelayForHttpMocks(page)
  await workspace.api('/api/skills/global/read-lock/bundle', 'POST', {
    base: null,
    changes: [
      { op: 'write', path: 'SKILL.md', content: manifest('read-lock', 'Read first') },
      { op: 'write', path: 'notes.txt', content: 'Keep these notes' },
      { op: 'write', path: 'other.txt', content: 'Other file' },
    ],
  })
  await page.goto(workspacePath('/skills'))
  await authenticateWorkspace(page)
  await editSkill(page, 'read-lock')
  const dialog = page.getByRole('dialog', { name: 'Edit skill' })
  const editor = dialog.getByLabel('Supporting file content')
  const read = Promise.withResolvers<void>()
  let failing = true
  await page.route(/\/skills\/global\/read-lock\/file\?path=notes\.txt$/, async (route) => {
    if (failing)
      return route.fulfill({ status: 503, json: { error: 'The disk is asleep.' } })
    await read.promise
    await route.continue()
  })
  await openFile(page, 'notes.txt')
  await expect(dialog.getByRole('alert')).toContainText('The disk is asleep.')
  await expect(editor).toHaveCount(0)
  failing = false
  try {
    await dialog.getByRole('button', { name: 'Try again', exact: true }).click()
    await expect(dialog.getByText('Loading notes.txt…')).toBeVisible()
    await row(page, 'other.txt').press('Shift+F10')
    const download = page.waitForEvent('download')
    await dialog.getByRole('menuitem', { name: 'Download file' }).click()
    expect((await download).suggestedFilename()).toBe('other.txt')
    await expect(dialog).toContainText('Loading notes.txt…')
    await expect(editor).toHaveCount(0)
  }
  finally {
    read.resolve()
  }

  await expect(editor).toHaveValue('Keep these notes')
  await expect(dialog.getByRole('button', { name: 'Save skill' })).toBeDisabled()
})

test('an unreadable upload is skipped and undoing the others clears the change notice', async ({ page, workspace }) => {
  await workspace.api('/api/skills/global/upload-errors/bundle', 'POST', { base: null, changes: [{ op: 'write', path: 'SKILL.md', content: manifest('upload-errors', 'Local files') }] })
  await page.goto(workspacePath('/skills'))
  await authenticateWorkspace(page)
  await editSkill(page, 'upload-errors')
  const dialog = page.getByRole('dialog', { name: 'Edit skill' })
  await page.evaluate(() => {
    const read = File.prototype.arrayBuffer
    File.prototype.arrayBuffer = async function () {
      if (this.name === 'broken.txt')
        throw new DOMException('Unreadable', 'NotReadableError')
      return read.call(this)
    }
  })
  await dialog.getByLabel('Upload skill files').setInputFiles(['first.txt', 'broken.txt', 'last.txt'].map(name => ({
    name,
    mimeType: 'text/plain',
    buffer: Buffer.from(name),
  })))
  await expect(dialog.getByRole('alert')).toContainText('Could not read broken.txt.')
  await expect(dialog).toContainText('2 unsaved changes')
  await row(page, 'first.txt').press('Delete')
  await row(page, 'last.txt').press('Delete')
  await expect(dialog).toContainText('All changes saved')

  await dialog.getByRole('button', { name: 'New file', exact: true }).click()
  await page.getByLabel('New file path').fill('deploy.zsh')
  await expect(page.getByLabel('Executable script')).toBeChecked()
  await page.getByRole('button', { name: 'Create file', exact: true }).click()
  await expect(dialog.getByLabel('Supporting file content')).toHaveValue('#!/usr/bin/env zsh\n\n')
})

test('saving locks draft mutations until the batch completes', async ({ page, workspace }) => {
  await useRelayForHttpMocks(page)
  await workspace.api('/api/skills/global/save-lock/bundle', 'POST', { base: null, changes: [{ op: 'write', path: 'SKILL.md', content: manifest('save-lock', 'Initial') }] })
  const pending = Promise.withResolvers<void>()
  await page.route(/\/skills\/global\/save-lock\/bundle$/, async (route) => {
    if (route.request().method() === 'POST')
      await pending.promise
    await route.continue()
  })
  await authenticateWorkspace(page, '/skills')
  await editSkill(page, 'save-lock')
  const editor = page.getByLabel('Skill content')
  const submitted = manifest('save-lock', 'Submitted')
  await editor.fill(submitted)
  await page.getByRole('button', { name: 'Save skill', exact: true }).click()
  try {
    await expect(editor).toHaveAttribute('readonly', '')
    await expect(page.getByRole('button', { name: 'New file', exact: true })).toBeDisabled()
    await expect(page.getByRole('button', { name: 'Cancel', exact: true })).toBeDisabled()
  }
  finally {
    pending.resolve()
  }

  await expect(page.getByRole('dialog', { name: 'Edit skill' }).getByText('All changes saved')).toBeVisible()
  await openFile(page, 'SKILL.md')
  await expect(editor).not.toHaveAttribute('readonly', '')
  await expect(editor).toHaveValue(submitted)
  expect((await workspace.api('/api/skills/global/save-lock/file?path=SKILL.md')).content).toBe(submitted)
})

test('file context menus rename, change modes, download and delete the selected file', async ({ page, workspace }) => {
  await useRelayForHttpMocks(page)
  await workspace.api('/api/skills/global/menu-demo/bundle', 'POST', {
    base: null,
    changes: [
      { op: 'write', path: 'SKILL.md', content: manifest('menu-demo', 'Menus') },
      { op: 'write', path: 'notes.txt', content: 'Keep these bytes\n' },
    ],
  })
  await authenticateWorkspace(page, '/skills')
  await editSkill(page, 'menu-demo')
  const menu = async (filePath: string) => {
    await row(page, filePath).hover()
    await page.getByRole('button', { name: `Actions for ${filePath}`, exact: true }).click()
    return page.getByRole('menu', { name: `Actions for ${filePath}`, exact: true })
  }

  await expect((await menu('SKILL.md')).getByRole('menuitem', { name: 'Download file' })).toBeFocused()
  await page.keyboard.press('Escape')
  const notesMenu = await menu('notes.txt')
  await expect(notesMenu.getByRole('menuitem', { name: /Rename or move/ })).toBeFocused()
  await page.keyboard.press('ArrowDown')
  await expect(notesMenu.getByRole('menuitemcheckbox', { name: 'Make executable' })).toBeFocused()
  await notesMenu.getByRole('menuitem', { name: /Rename or move/ }).click()
  await page.getByLabel('New path', { exact: true }).fill('renamed.txt')
  await page.getByRole('button', { name: 'Rename', exact: true }).click()
  await (await menu('renamed.txt')).getByRole('menuitemcheckbox', { name: 'Make executable' }).click()
  await expect(row(page, 'renamed.txt').locator('..')).toContainText('+x')
  const download = page.waitForEvent('download')
  await (await menu('renamed.txt')).getByRole('menuitem', { name: 'Download file' }).click()
  expect((await download).suggestedFilename()).toBe('renamed.txt')
  await (await menu('renamed.txt')).getByRole('menuitem', { name: /Delete file/ }).click()
  await expect(row(page, 'renamed.txt')).toHaveCount(0)
  const restore = page.getByRole('button', { name: 'Restore notes.txt', exact: true })
  await expect(restore).toBeVisible()
  await expect(restore).toBeEnabled()
  await page.getByRole('button', { name: 'New file', exact: true }).click()
  await page.getByLabel('New file path').fill('notes.txt/child')
  await page.getByRole('button', { name: 'Create file', exact: true }).click()
  await expect(restore).toBeDisabled()
})

test('new-skill scope stays fixed while supporting files are staged', async ({ page, workspace }) => {
  await useRelayForHttpMocks(page)
  const pending = Promise.withResolvers<void>()
  await page.route(/\/skills\/uploads$/, async (route) => {
    await pending.promise
    await route.continue()
  })
  await authenticateWorkspace(page, '/skills')
  await page.getByRole('button', { name: 'New skill', exact: true }).click()
  await page.getByLabel('Skill name').fill('scope-lock')
  await page.getByLabel('Skill content').fill(manifest('scope-lock', 'Fixed destination'))
  await page.getByLabel('Upload skill files').setInputFiles({ name: 'asset.bin', mimeType: 'application/octet-stream', buffer: Buffer.from([0, 1, 2]) })
  await page.getByRole('button', { name: 'Save skill', exact: true }).click()
  try {
    await expect(page.getByRole('dialog', { name: 'New skill' }).getByRole('combobox', { name: 'Scope', exact: true })).toBeDisabled()
    await expect(page.getByLabel('Skill name')).toBeDisabled()
  }
  finally {
    pending.resolve()
  }

  await expect(page.getByRole('dialog', { name: 'Edit skill' }).getByText('All changes saved')).toBeVisible()
  expect((await workspace.api('/api/skills/global/scope-lock/bundle')).scope).toBe('global')
})

test('an archive cannot be replaced while its upload is pending', async ({ page }) => {
  await useRelayForHttpMocks(page)
  const pending = Promise.withResolvers<void>()
  await page.route(/\/skills\/uploads$/, async (route) => {
    await pending.promise
    await route.continue()
  })
  await authenticateWorkspace(page, '/skills')
  await page.getByRole('button', { name: 'Import', exact: true }).click()
  await page.getByLabel('Skill archive').setInputFiles({ name: 'archive-a.zip', mimeType: 'application/zip', buffer: storedZip({ 'archive-a/SKILL.md': manifest('archive-a', 'A') }) })
  await page.getByRole('button', { name: 'Import skill', exact: true }).click()
  try {
    await expect(page.getByLabel('Skill archive')).toBeDisabled()
    await expect(page.getByRole('button', { name: 'Choose another archive', exact: true })).toBeDisabled()
    await page.getByLabel('Skill archive').setInputFiles({ name: 'archive-b.zip', mimeType: 'application/zip', buffer: storedZip({ 'archive-b/SKILL.md': manifest('archive-b', 'B') }) })
    await expect(page.getByRole('dialog', { name: 'Import a skill' }).getByText('archive-a.zip', { exact: true })).toBeVisible()
  }
  finally {
    pending.resolve()
  }

  await expect(page.getByRole('dialog', { name: 'Edit skill' }).getByRole('heading', { name: 'archive-a', exact: true })).toBeVisible()
})

test('plugin skill source candidates reset when its fields or the folder change', async ({ page }) => {
  await useRelayForHttpMocks(page)
  await page.route('**/api/plugins', route => route.fulfill({
    json: {
      packages: [{
        id: 'github',
        builtin: true,
        status: 'active',
        active: '1.0.0',
        manifest: {
          id: 'github',
          name: 'GitHub',
          version: '1.0.0',
          apiVersion: 2,
          description: 'Import skills from repositories.',
          capabilities: ['http'],
          skillSources: [{
            name: 'repository',
            title: 'GitHub repository',
            description: 'A public or private repository this account can read.',
            fields: [
              {
                key: 'repository',
                title: 'Repository',
                type: 'string',
                required: true,
                placeholder: 'owner/name or https://github.com/owner/name/tree/main/skills',
              },
              { key: 'ref', title: 'Branch, tag or commit', type: 'string' },
            ],
          }],
        },
        versions: [],
      }],
      capabilities: [],
      connections: [{
        id: 'work',
        pluginId: 'github',
        name: 'Work',
        enabled: true,
        settings: {},
        status: { state: 'ready' },
        requests: [],
      }],
    },
  }))
  const requests: Record<string, unknown>[] = []
  await page.route(/\/skills\/import$/, async (route) => {
    requests.push(route.request().postDataJSON())
    await route.fulfill({ json: { imported: null, candidates: ['skills/first', 'skills/old-repo'] } })
  })
  await authenticateWorkspace(page, '/skills')
  const base = {
    source: 'plugin',
    scope: 'global',
    pluginId: 'github',
    skillSource: 'repository',
    instance: 'work',
  }
  for (const [label, value, expected] of [
    ['Repository', 'bob/new-repo', { location: { repository: 'bob/new-repo' } }],
    ['Folder', 'skills/new-folder', { location: { repository: 'alice/old-repo' }, folder: 'skills/new-folder' }],
    ['Branch, tag or commit', 'develop', { location: { repository: 'alice/old-repo', ref: 'develop' } }],
  ] as const) {
    await page.getByRole('button', { name: 'Import', exact: true }).click()
    const dialog = page.getByRole('dialog', { name: 'Import a skill', exact: true })
    await dialog.getByRole('button', { name: 'GitHub repository', exact: true }).click()
    await expect(dialog.getByRole('button', { name: 'Import skill', exact: true })).toBeDisabled()
    await dialog.getByLabel('Repository', { exact: true }).fill('alice/old-repo')
    await dialog.getByRole('button', { name: 'Import skill', exact: true }).click()
    await expect.poll(() => requests.at(-1)).toEqual({ ...base, location: { repository: 'alice/old-repo' } })
    // A candidate is a folder: choosing one submits it as the folder.
    await dialog.getByRole('radiogroup', { name: 'Skill folder', exact: true }).getByText('skills/old-repo', { exact: true }).click()
    await dialog.getByLabel(label, { exact: true }).fill(value)
    await expect(dialog.getByRole('radiogroup', { name: 'Skill folder', exact: true })).toHaveCount(0)
    await dialog.getByRole('button', { name: 'Import skill', exact: true }).click()
    await expect.poll(() => requests.at(-1)).toEqual({ ...base, ...expected })
    await dialog.getByRole('button', { name: 'Close dialog', exact: true }).click()
  }

  // A chosen candidate is sent back as the folder to import.
  await page.getByRole('button', { name: 'Import', exact: true }).click()
  const dialog = page.getByRole('dialog', { name: 'Import a skill', exact: true })
  await dialog.getByRole('button', { name: 'GitHub repository', exact: true }).click()
  await dialog.getByLabel('Repository', { exact: true }).fill('alice/old-repo')
  await dialog.getByRole('button', { name: 'Import skill', exact: true }).click()
  await dialog.getByRole('radiogroup', { name: 'Skill folder', exact: true }).getByText('skills/first', { exact: true }).click()
  await dialog.getByRole('button', { name: 'Import selected skill', exact: true }).click()
  await expect.poll(() => requests.at(-1)).toEqual({ ...base, location: { repository: 'alice/old-repo' }, folder: 'skills/first' })
})

test('pending replacement reads lock draft resets and source mutations', async ({ page, workspace }) => {
  await useRelayForHttpMocks(page)
  await workspace.api('/api/skills/global/upload-race/bundle', 'POST', { base: null, changes: [{ op: 'write', path: 'SKILL.md', content: manifest('upload-race', 'Original') }] })
  await page.route(/\/skills\/global\/upload-race\/bundle$/, async (route) => {
    const bundle = await workspace.api('/api/skills/global/upload-race/bundle')
    await route.fulfill({
      json: {
        ...bundle,
        source: pluginSource(),
      },
    })
  })
  await authenticateWorkspace(page, '/skills')
  await editSkill(page, 'upload-race')
  await page.getByLabel('Skill content').fill(manifest('upload-race', 'Unsaved'))
  await page.evaluate(() => {
    const state = window as unknown as { skillReadStarted: boolean, releaseSkillRead: () => void }
    const pending = Promise.withResolvers<void>()
    state.skillReadStarted = false
    state.releaseSkillRead = pending.resolve
    const read = File.prototype.arrayBuffer
    File.prototype.arrayBuffer = async function () {
      if (this.name === 'SKILL.md') {
        state.skillReadStarted = true
        await pending.promise
      }

      return read.call(this)
    }
  })
  const replacement = manifest('upload-race', 'Replacement survives')
  await page.getByLabel('Upload skill files').setInputFiles({ name: 'SKILL.md', mimeType: 'text/markdown', buffer: Buffer.from(replacement) })
  try {
    await expect.poll(() => page.evaluate(() => (window as unknown as { skillReadStarted: boolean }).skillReadStarted)).toBe(true)
    await expect(page.getByRole('button', { name: 'Discard', exact: true })).toBeDisabled()
    await page.getByRole('button', { name: 'Open imported source', exact: true }).click()
    await expect(page.getByRole('button', { name: 'Check for updates', exact: true })).toHaveCount(0)
  }
  finally {
    await page.evaluate(() => (window as unknown as { releaseSkillRead: () => void }).releaseSkillRead())
  }

  await openFile(page, 'SKILL.md')
  await expect(page.getByLabel('Skill content')).toHaveValue(replacement)
  await expect(page.getByRole('button', { name: 'Save skill', exact: true })).toBeEnabled()
})

test('detaching a plugin source preserves unsaved files', async ({ page, workspace }) => {
  const detachGate = Promise.withResolvers<void>()
  let detachStarted = false
  await useRelayForHttpMocks(page)
  await workspace.api('/api/skills/global/detach-draft/bundle', 'POST', { base: null, changes: [{ op: 'write', path: 'SKILL.md', content: manifest('detach-draft', 'Initial') }] })
  const source = pluginSource()
  let detached = false
  await page.route(/\/skills\/global\/detach-draft\/bundle$/, async (route) => {
    const bundle = await workspace.api('/api/skills/global/detach-draft/bundle')
    await route.fulfill({ json: { ...bundle, source: detached ? null : source } })
  })
  await page.route(/\/skills\/global\/detach-draft\/source$/, async (route) => {
    expect(route.request().method()).toBe('DELETE')
    detachStarted = true
    await detachGate.promise
    detached = true
    await route.fulfill({ json: { detached: true } })
  })
  await authenticateWorkspace(page, '/skills')
  await editSkill(page, 'detach-draft')
  const edited = manifest('detach-draft', 'Unsaved local changes')
  await page.getByLabel('Skill content').fill(edited)
  await page.getByRole('button', { name: 'Open imported source', exact: true }).click()
  await page.getByRole('button', { name: 'Detach source', exact: true }).click()
  await page.getByRole('button', { name: 'Confirm detach', exact: true }).click()
  try {
    await expect.poll(() => detachStarted).toBe(true)
    await expect(page.getByRole('button', { name: 'Close source', exact: true })).toBeDisabled()
    await expect(page.getByRole('button', { name: 'Imported source', exact: true })).toBeDisabled()
    await row(page, 'SKILL.md').click()
    await expect(page.getByRole('button', { name: 'Confirm detach', exact: true })).toBeVisible()
  }
  finally {
    detachGate.resolve()
  }

  await expect(page.getByRole('button', { name: 'Save skill', exact: true })).toBeEnabled()
  await expect(page.getByRole('dialog', { name: 'Edit skill' })).toContainText('1 unsaved change')
  await openFile(page, 'SKILL.md')
  await expect(page.getByLabel('Skill content')).toHaveValue(edited)
  expect((await workspace.api('/api/skills/global/detach-draft/file?path=SKILL.md')).content).toContain('Initial')
})

test('a source update ignores file responses from the preceding revision', async ({ page, workspace }) => {
  await useRelayForHttpMocks(page)
  await workspace.api('/api/skills/global/read-race/bundle', 'POST', {
    base: null,
    changes: [
      { op: 'write', path: 'SKILL.md', content: manifest('read-race', 'Revision reads') },
      { op: 'write', path: 'notes.txt', content: 'Old notes' },
    ],
  })
  const source = pluginSource()
  const latest = 'b'.repeat(40)
  const oldGate = Promise.withResolvers<void>()
  const newGate = Promise.withResolvers<void>()
  let reads = 0
  await page.route(/\/skills\/global\/read-race\/bundle$/, async (route) => {
    await route.fulfill({ json: { ...await workspace.api('/api/skills/global/read-race/bundle'), source } })
  })
  await page.route(/\/skills\/global\/read-race\/file\?/, async (route) => {
    if (new URL(route.request().url()).searchParams.get('path') !== 'notes.txt') {
      await route.continue()
      return
    }

    const response = await workspace.api('/api/skills/global/read-race/file?path=notes.txt')
    reads += 1
    await (reads === 1 ? oldGate : newGate).promise
    await route.fulfill({ json: response })
  })
  await page.route(/\/skills\/global\/read-race\/source$/, route => route.fulfill({
    json: {
      source,
      latest: { version: latest, message: 'New notes', date: '2026-10-14T00:00:00Z' },
      current: false,
      changes: [{ path: 'notes.txt', status: 'modified', binary: false }],
    },
  }))
  await page.route(/\/skills\/global\/read-race\/source\/update$/, async (route) => {
    const current = await workspace.api('/api/skills/global/read-race/bundle')
    const saved = await workspace.api('/api/skills/global/read-race/bundle', 'POST', { base: current.revision, changes: [{ op: 'write', path: 'notes.txt', content: 'New notes' }] })
    await route.fulfill({ json: { ...saved, source: { ...source, version: latest } } })
  })
  try {
    await authenticateWorkspace(page, '/skills')
    await editSkill(page, 'read-race')
    await openFile(page, 'notes.txt')
    await expect.poll(() => reads).toBe(1)
    await page.getByRole('button', { name: 'Open imported source', exact: true }).click()
    await page.getByRole('button', { name: 'Check for updates', exact: true }).click()
    await page.getByRole('button', { name: /^Update to/ }).click()
    await expect.poll(() => reads).toBe(2)
    const oldResponse = page.waitForResponse(response => response.url().includes('/read-race/file?path=notes.txt'))
    oldGate.resolve()
    await (await oldResponse).finished()
    await page.evaluate(() => new Promise<void>(resolve => requestAnimationFrame(() => resolve())))
    newGate.resolve()
    await expect(page.getByLabel('Supporting file content')).toHaveValue('New notes')
  }
  finally {
    oldGate.resolve()
    newGate.resolve()
  }
})

test('members browse a skill bundle read-only', async ({ page, workspace }, testInfo) => {
  await useRelayForHttpMocks(page)
  await workspace.api('/api/skills/global/reader/bundle', 'POST', {
    base: null,
    changes: [
      { op: 'write', path: 'SKILL.md', content: manifest('reader', 'Read the playbook') },
      {
        op: 'write',
        path: 'scripts/check.sh',
        content: '#!/bin/sh\necho ok\n',
        executable: true,
      },
    ],
  })
  await page.route('**/api/account/session', async (route) => {
    const session = await (await route.fetch()).json()
    session.installations = session.installations.map((installation: object) => ({ ...installation, role: 'member' }))
    await route.fulfill({ json: session })
  })
  await authenticateWorkspace(page, '/skills')
  await expect(page.getByRole('button', { name: 'New skill', exact: true })).toHaveCount(0)
  await expect(page.getByRole('button', { name: 'Import', exact: true })).toHaveCount(0)
  await page.getByRole('link', { name: 'reader', exact: true }).click()
  await page.getByRole('button', { name: 'View files of reader', exact: true }).click()
  const viewer = page.getByRole('dialog', { name: 'View skill' })
  await expect(viewer.getByText('Only the owner can edit skills.')).toBeVisible()
  await openFile(page, 'SKILL.md')
  await expect(viewer.getByRole('heading', { name: 'reader', level: 1 })).toBeVisible()
  await expect(page.getByRole('button', { name: 'New file', exact: true })).toHaveCount(0)
  await expect(page.getByRole('button', { name: 'Save skill', exact: true })).toHaveCount(0)
  await openFile(page, 'scripts/check.sh')
  await expect(page.getByLabel('Supporting file content')).toHaveAttribute('readonly', '')
  await expect(page.getByRole('switch', { name: 'Executable' })).toHaveCount(0)
  await capture(page, testInfo, 'skill-member-readonly')
})

isolatedWorkspaceTest('reviews a source update as a diff before replacing local files', async ({ page, workspace }, testInfo) => {
  await useRelayForHttpMocks(page)
  await workspace.api('/api/skills/global/upstream/bundle', 'POST', {
    base: null,
    changes: [
      { op: 'write', path: 'SKILL.md', content: manifest('upstream', 'Imported from GitHub') },
      {
        op: 'write',
        path: 'scripts/lint.sh',
        content: '#!/bin/sh\npnpm lint\n',
        executable: true,
      },
    ],
  })
  const source = pluginSource({
    label: 'acme/agent-skills',
    location: { repository: 'acme/agent-skills', ref: 'main' },
    url: 'https://github.com/acme/agent-skills/tree/1a2b3c4d5e6f7a8b9c0d/skills/upstream',
    folder: 'skills/upstream',
    version: '1a2b3c4d5e6f7a8b9c0d',
    importedAt: Date.now() - 86400000,
    modified: true,
  })
  const latest = '9f8e7d6c5b4a39281706'
  let updated: { version: string, base: string } | undefined
  const answer = Promise.withResolvers<void>()
  await page.route(/\/api\/skills$/, async (route) => {
    const skills = await (await route.fetch()).json()
    await route.fulfill({ json: skills.map((skill: { name: string }) => skill.name === 'upstream' ? { ...skill, source } : skill) })
  })
  await page.route(/\/skills\/global\/upstream\/bundle$/, async (route) => {
    const bundle = await (await route.fetch()).json()
    await route.fulfill({ json: { ...bundle, source } })
  })
  await page.route(/\/skills\/global\/upstream\/source$/, route => route.fulfill({
    json: {
      source,
      latest: { version: latest, message: 'Teach the skill to lint docs\n\nAlso checks links.', date: new Date().toISOString() },
      current: false,
      changes: [
        {
          path: 'SKILL.md',
          status: 'modified',
          binary: false,
          lines: [
            { kind: 'context', text: '---' },
            { kind: 'context', text: 'name: upstream' },
            { kind: 'removed', text: 'description: Imported from GitHub' },
            { kind: 'added', text: 'description: Lint code and docs before review' },
            { kind: 'context', text: '---' },
            { kind: 'gap', text: '12 unchanged lines' },
            { kind: 'context', text: '## Checks' },
            { kind: 'added', text: '- Run `scripts/lint-docs.sh` for Markdown.' },
          ],
        },
        {
          path: 'scripts/lint-docs.sh',
          status: 'added',
          binary: false,
          lines: [{ kind: 'added', text: '#!/bin/sh' }, { kind: 'added', text: 'pnpm markdownlint "**/*.md"' }],
        },
        { path: 'assets/old-diagram.png', status: 'removed', binary: true },
      ],
    },
  }))
  await page.route(/\/skills\/global\/upstream\/source\/update$/, async (route) => {
    updated = route.request().postDataJSON()
    await answer.promise
    const bundle = await workspace.api('/api/skills/global/upstream/bundle')
    await route.fulfill({ json: { ...bundle, source: { ...source, version: latest, modified: false } } })
  })

  await authenticateWorkspace(page, '/skills')
  await page.getByRole('link', { name: 'upstream', exact: true }).click()
  await expect(page.getByTestId('skill-source')).toContainText('acme/agent-skills')
  await expect(page.getByTestId('skill-source')).toContainText('1a2b3c4')
  await capture(page, testInfo, 'skills-list')
  await editSkill(page, 'upstream')
  await page.getByRole('button', { name: 'Open imported source', exact: true }).click()
  // The plugin's label, folder and link; no address is built on the client.
  await expect(page.getByRole('dialog', { name: 'Edit skill' }).getByRole('link', { name: 'acme/agent-skills' })).toHaveAttribute('href', source.url)
  await expect(page.getByText('skills/upstream', { exact: true })).toBeVisible()
  await expect(page.getByText('This skill was edited in Cairn since its last import.')).toBeVisible()
  await page.getByRole('button', { name: 'Check for updates', exact: true }).click()
  const update = page.getByRole('region', { name: 'Available update' })
  await expect(update).toContainText('Teach the skill to lint docs')
  await expect(update.getByText('description: Lint code and docs before review')).toBeVisible()
  await expect(update.getByText('12 unchanged lines')).toBeVisible()
  await update.getByText('Teach the skill to lint docs').scrollIntoViewIfNeeded()
  await update.getByText('Teach the skill to lint docs').evaluate(element => element.closest('.overflow-auto')!.scrollBy(0, element.getBoundingClientRect().top - 180))
  await capture(page, testInfo, 'skill-source-diff')
  await update.getByRole('button', { name: 'Update to 9f8e7d6', exact: true }).click()
  await expect(page.getByRole('alert').filter({ hasText: 'Edits made in Cairn since the import will be lost.' })).toBeVisible()
  await update.getByRole('button', { name: 'Replace my edits', exact: true }).click()
  try {
    await expect.poll(() => updated?.version).toBe(latest)
    expect(updated!.base).toMatch(/\w{16,}/)
    // Nothing was typed here, but the page stays to say how the update ends.
    await page.goBack()
    await expect(page.locator('.toast')).toContainText('Something is still being saved')
    await expect(page).toHaveURL(/\/skills\/global\/upstream$/)
  }
  finally {
    answer.resolve()
  }

  await expect(page.getByRole('dialog', { name: 'Edit skill' }).getByText('Skill updated from its source', { exact: true })).toBeVisible()
  // The update refreshes the skill list; finish its route handlers before teardown disposes their responses.
  await page.unrouteAll({ behavior: 'wait' })
})

async function readingSkills(workspace: Workspace) {
  await workspace.api('/api/skills/global/reading/bundle', 'POST', {
    base: null,
    changes: [
      { op: 'write', path: 'SKILL.md', content: '---\nname: reading\ndescription: Read a change before it ships\nlicense: MIT\n---\n\n# Reading\n\nFollow [the checklist](docs/check%20list.md).\n\n## Usage\n\nFirst.\n\n## Usage\n\nThen.\n' },
      { op: 'write', path: 'docs/check list.md', content: '# Checklist\n\nThen run [the probe](../../reading/probe.mjs) or read [the lost page](lost.md), not [the one above](../../probe.mjs) nor [the end](../SKILL.md#usage-1).\n' },
      { op: 'write', path: 'probe.mjs', content: 'export const probe = 1\n' },
    ],
  })
  await workspace.api('/api/skills/global/writing/bundle', 'POST', {
    base: null,
    changes: [{ op: 'write', path: 'SKILL.md', content: manifest('writing', 'Turn commits into news') }],
  })
}

isolatedWorkspaceTest('a skill is read beside its list, file by file', async ({ page, workspace }) => {
  await useRelayForHttpMocks(page)
  await readingSkills(workspace)
  let failing = true
  await page.route(/\/skills\/global\/reading\/file\?/, async (route) => {
    if (failing && route.request().url().includes('probe.mjs'))
      return route.fulfill({ status: 503, json: { error: 'The disk is asleep.' } })
    return route.continue()
  })
  await authenticateWorkspace(page, '/skills')
  await page.getByRole('link', { name: 'reading', exact: true }).click()
  await expect(page).toHaveURL(/\/skills\/global\/reading$/)
  const reader = page.getByRole('article', { name: 'reading', exact: true })
  await expect(reader.getByRole('heading', { name: 'reading', exact: true })).toHaveCount(1)
  await expect(reader).toContainText('Read a change before it ships')
  await expect(reader).toContainText('MIT')

  // The links between the files of a skill open them here.
  await reader.getByRole('link', { name: 'the checklist', exact: true }).click()
  const checklist = reader.getByRole('button', { name: 'docs/check list.md', exact: true })
  await expect(checklist).toHaveAttribute('aria-pressed', 'true')
  await expect(checklist).toBeFocused()
  await reader.getByRole('link', { name: 'the lost page', exact: true }).click()
  await expect(page.locator('.toast')).toContainText('lost.md is not in this skill.')
  await reader.getByRole('link', { name: 'the one above', exact: true }).click()
  await expect(page.locator('.toast')).toContainText('../../probe.mjs is not in this skill.')
  await reader.getByRole('link', { name: 'the end', exact: true }).click()
  await expect(reader.getByRole('heading', { name: 'Usage', exact: true }).nth(1)).toBeFocused()
  await checklist.click()
  await reader.getByRole('link', { name: 'the probe', exact: true }).click()
  await expect(reader.getByRole('alert')).toContainText('probe.mjs could not be read. The disk is asleep.')
  failing = false
  await reader.getByRole('button', { name: 'Try again', exact: true }).press('Enter')
  await expect(reader).toContainText('export const probe = 1')
  await expect(reader.getByRole('button', { name: 'probe.mjs', exact: true })).toBeFocused()
  await expect(reader.getByRole('alert')).toHaveCount(0)
  await expect(page).toHaveURL(/\/skills\/global\/reading$/)
})

isolatedWorkspaceTest('a skill edited elsewhere is read as it is now', async ({ page, workspace }) => {
  await useRelayForHttpMocks(page)
  await readingSkills(workspace)
  await authenticateWorkspace(page, '/skills')
  const row = page.getByRole('link', { name: 'writing', exact: true })
  await expect(row).toContainText('Turn commits into news')
  const { revision } = await workspace.api('/api/skills/global/writing/bundle')
  await workspace.api('/api/skills/global/writing/bundle', 'POST', {
    base: revision,
    changes: [{ op: 'write', path: 'SKILL.md', content: `${manifest('writing', 'Turn a week into news')}\nStart with what changed for people.\n` }],
  })
  await row.click()
  const reader = page.getByRole('article', { name: 'writing', exact: true })
  await expect(reader).toContainText('Start with what changed for people.')
  await expect(reader).toContainText('Turn a week into news')

  // Even when its files cannot be listed again, the instructions follow the description.
  await page.route(/\/skills\/global\/writing\/bundle/, route => route.fulfill({ status: 503, json: { error: 'The disk is asleep.' } }))
  const current = await workspace.api('/api/skills/global/writing/bundle')
  await workspace.api('/api/skills/global/writing/bundle', 'POST', {
    base: current.revision,
    changes: [{ op: 'write', path: 'SKILL.md', content: `${manifest('writing', 'Turn a month into news')}\nStart with the numbers.\n` }],
  })
  await page.evaluate(() => window.dispatchEvent(new Event('online')))
  await expect(reader).toContainText('Turn a month into news')
  await expect(reader).toContainText('Start with the numbers.')
  await expect(reader).not.toContainText('Start with what changed for people.')
})

isolatedWorkspaceTest('a file removed elsewhere leaves the keyboard on the skill', async ({ page, workspace }) => {
  await useRelayForHttpMocks(page)
  await readingSkills(workspace)
  await authenticateWorkspace(page, '/skills/global/reading')
  const reader = page.getByRole('article', { name: 'reading', exact: true })

  async function change(...changes: object[]) {
    const { revision } = await workspace.api('/api/skills/global/reading/bundle')
    await workspace.api('/api/skills/global/reading/bundle', 'POST', { base: revision, changes })
    await page.evaluate(() => window.dispatchEvent(new Event('online')))
  }

  const probe = reader.getByRole('button', { name: 'probe.mjs', exact: true })
  await probe.focus()
  await probe.press('Enter')
  await expect(probe).toHaveAttribute('aria-pressed', 'true')
  await change({ op: 'delete', path: 'probe.mjs' })
  await expect(probe).toHaveCount(0)
  await expect(reader.getByRole('button', { name: 'SKILL.md', exact: true })).toBeFocused()

  // So does a link of a file that is gone, once no file is left to choose from.
  await reader.getByRole('button', { name: 'docs/check list.md', exact: true }).click()
  await reader.getByRole('link', { name: 'the lost page', exact: true }).focus()
  await change({ op: 'delete', path: 'docs/check list.md' })
  await expect(reader.getByRole('group', { name: 'Files', exact: true })).toHaveCount(0)
  await expect(reader.getByRole('heading', { name: 'reading', exact: true })).toBeFocused()
})

isolatedWorkspaceTest('a skill shows its own images and leads to its sections', async ({ page, workspace }) => {
  const logo = 'iVBORw0KGgoAAAANSUhEUgAAAAIAAAACCAIAAAD91JpzAAAAFUlEQVR4nGNkYPjPwMDAxAADCBYAIB4BBGnS1BQAAAAASUVORK5CYII='
  await workspace.api('/api/skills/global/drawn/bundle', 'POST', {
    base: null,
    changes: [
      { op: 'write', path: 'SKILL.md', content: `${manifest('drawn', 'Drawn steps')}\n# Drawn\n\n[Last steps](#last-steps), [nowhere](#nowhere), [the top](#drawn), [again](#drawn-1), [back up](#), [to the top](#top)\n\n![Flow](assets/flow%20chart.png)\n\n![Lost](assets/lost.png)\n\n${'Read on.\n\n'.repeat(60)}## Last steps\n\nShip it.\n` },
      {
        op: 'write',
        path: 'assets/flow chart.png',
        content: logo,
        encoding: 'base64',
      },
    ],
  })
  await authenticateWorkspace(page, '/skills/global/drawn')
  const reader = page.getByRole('article', { name: 'drawn', exact: true })
  const flow = reader.getByRole('img', { name: 'Flow', exact: true })
  await expect(flow).toBeVisible()
  await expect.poll(() => flow.evaluate((image: HTMLImageElement) => image.naturalWidth)).toBeGreaterThan(0)
  await expect(reader).toContainText('Lost · File unavailable')

  await reader.getByRole('link', { name: 'nowhere', exact: true }).click()
  await expect(page.locator('.toast')).toContainText('There is no “nowhere” section in SKILL.md.')
  await reader.getByRole('link', { name: 'Last steps', exact: true }).press('Enter')
  const section = reader.getByRole('heading', { name: 'Last steps', exact: true })
  await expect(section).toBeFocused()
  await expect(section).toBeInViewport()
  // The title of the page stands for the first heading, and counts as one.
  await reader.getByRole('link', { name: 'again', exact: true }).press('Enter')
  await expect(reader.locator('.markdown').getByRole('heading', { name: 'Drawn', exact: true })).toBeFocused()
  for (const top of ['the top', 'back up', 'to the top']) {
    await reader.getByRole('link', { name: top, exact: true }).press('Enter')
    await expect(reader.locator('header').getByRole('heading', { name: 'drawn', exact: true })).toBeFocused()
  }

  expect(page.context().pages()).toHaveLength(1)
})

isolatedWorkspaceTest('a text named like an image is read as text', async ({ page, workspace }) => {
  const pointer = 'version https://git-lfs.github.com/spec/v1\nsize 132735\n'
  await workspace.api('/api/skills/global/pointed/bundle', 'POST', {
    base: null,
    changes: [
      { op: 'write', path: 'SKILL.md', content: `${manifest('pointed', 'Stored elsewhere')}\n![Logo](logo.png)\n\nThe end.\n` },
      { op: 'write', path: 'logo.png', content: pointer },
    ],
  })
  await authenticateWorkspace(page, '/skills/global/pointed')
  const reader = page.getByRole('article', { name: 'pointed', exact: true })
  const file = reader.getByRole('button', { name: 'logo.png', exact: true })
  await expect(file).toBeVisible()
  await expect(reader).toContainText('The end.')
  await expect(reader.locator('img')).toHaveCount(0)
  await file.click()
  await expect(reader).toContainText('version https://git-lfs.github.com/spec/v1')
  await expect(reader.locator('img')).toHaveCount(0)
})

isolatedWorkspaceTest('an image that did not come can be asked for again', async ({ page, workspace }) => {
  await useRelayForHttpMocks(page)
  await workspace.api('/api/skills/global/drawn/bundle', 'POST', {
    base: null,
    changes: [
      { op: 'write', path: 'SKILL.md', content: `${manifest('drawn', 'Drawn steps')}\n![Flow](flow.svg)\n` },
      { op: 'write', path: 'flow.svg', content: '<svg xmlns="http://www.w3.org/2000/svg" width="40" height="20"><rect width="40" height="20"/></svg>' },
    ],
  })
  const first = Promise.withResolvers<void>()
  let reads = 0
  await page.route(/\/file\?path=flow/, async (route) => {
    if (++reads > 1)
      return route.continue()
    await first.promise
    return route.fulfill({ status: 503, json: { error: 'The disk is asleep.' } })
  })
  const reader = page.getByRole('article', { name: 'drawn', exact: true })
  try {
    await authenticateWorkspace(page, '/skills/global/drawn')
    await expect(reader).toContainText('Flow · Loading…')
  }
  finally {
    first.resolve()
  }

  await expect(reader).toContainText('Flow · File unavailable')
  await expect(reader.getByRole('alert')).toContainText('An image could not be read.')
  await reader.getByRole('button', { name: 'Load it again', exact: true }).press('Enter')
  await expect(reader.getByRole('img', { name: 'Flow', exact: true })).toBeVisible()
  await expect(reader.getByRole('alert')).toHaveCount(0)
  await expect(reader.getByRole('button', { name: 'SKILL.md', exact: true })).toBeFocused()
})

isolatedWorkspaceTest('an image that arrives leaves the keyboard on the section being read', async ({ page, workspace }) => {
  await useRelayForHttpMocks(page)
  const drawing = '<svg xmlns="http://www.w3.org/2000/svg" width="40" height="20"><rect width="40" height="20"/></svg>'
  await workspace.api('/api/skills/global/drawn/bundle', 'POST', {
    base: null,
    changes: [
      { op: 'write', path: 'SKILL.md', content: `${manifest('drawn', 'Drawn steps')}\n[Last steps](#last-steps), [the rule](#Rule_1)\n\n![Before](before.svg)\n\n## Last steps\n\n<a name="Rule_1"></a>Ship it.\n\n![After](after.svg)\n` },
      { op: 'write', path: 'before.svg', content: drawing },
      { op: 'write', path: 'after.svg', content: drawing },
    ],
  })
  const images = Promise.withResolvers<void>()
  await page.route(/\/file\?path=(?:before|after)/, async (route) => {
    await images.promise
    await route.continue()
  })
  await authenticateWorkspace(page, '/skills/global/drawn')
  const reader = page.getByRole('article', { name: 'drawn', exact: true })
  const section = reader.getByRole('heading', { name: 'Last steps', exact: true })
  try {
    await expect(reader).toContainText('After · Loading…')
    await reader.getByRole('link', { name: 'Last steps', exact: true }).press('Enter')
    await expect(section).toBeFocused()
  }
  finally {
    images.resolve()
  }

  await expect(reader.getByRole('img', { name: 'Before', exact: true })).toBeVisible()
  await expect(reader.getByRole('img', { name: 'After', exact: true })).toBeVisible()
  await expect(section).toBeFocused()

  await reader.getByRole('link', { name: 'the rule', exact: true }).press('Enter')
  await expect(reader.locator('a[name="Rule_1"]')).toBeFocused()
})

isolatedWorkspaceTest('an image two files show says when it did not come, whichever is read', async ({ page, workspace }) => {
  await useRelayForHttpMocks(page)
  await workspace.api('/api/skills/global/drawn/bundle', 'POST', {
    base: null,
    changes: [
      { op: 'write', path: 'SKILL.md', content: `${manifest('drawn', 'Drawn steps')}\n![Flow](flow.svg)\n` },
      { op: 'write', path: 'more.md', content: '# More\n\n![Flow again](flow.svg)\n' },
      { op: 'write', path: 'flow.svg', content: '<svg xmlns="http://www.w3.org/2000/svg" width="40" height="20"/>' },
    ],
  })
  const answer = Promise.withResolvers<void>()
  await page.route(/\/file\?path=flow/, async (route) => {
    await answer.promise
    await route.fulfill({ status: 503, json: { error: 'The disk is asleep.' } })
  })
  await authenticateWorkspace(page, '/skills/global/drawn')
  const reader = page.getByRole('article', { name: 'drawn', exact: true })
  try {
    await expect(reader).toContainText('Flow · Loading…')
    await reader.getByRole('button', { name: 'more.md', exact: true }).click()
    await expect(reader).toContainText('Flow again · Loading…')
  }
  finally {
    answer.resolve()
  }

  await expect(reader).toContainText('Flow again · File unavailable')
  await expect(reader.getByRole('button', { name: 'Load it again', exact: true })).toBeVisible()
})

isolatedWorkspaceTest('a project out of reach does not say its skills were removed', async ({ page }) => {
  await useRelayForHttpMocks(page)
  const scope = 'b9a4d3c0-0000-4000-8000-000000000000'
  await page.route(/\/api\/skills$/, route => route.fulfill({
    json: [{
      name: 'repository-unavailable',
      scope,
      valid: false,
      path: `repository:${scope}/`,
      description: 'Repository skills unavailable',
      error: 'Check the project\'s approved base branch, credentials and skill files.',
      content: '',
    }],
  }))
  await authenticateWorkspace(page, `/skills/${scope}/ship`)
  await expect(page.getByRole('heading', { name: 'The skills of this project cannot be read', exact: true })).toBeVisible()
  await expect(page.getByText('This skill is not here', { exact: true })).toHaveCount(0)

  // Beside its list there is nowhere to go back to.
  await expect(page.getByRole('button', { name: 'All skills', exact: true })).toHaveCount(0)
  await page.goto(workspacePath('/skills'))
  await page.getByRole('link', { name: 'Skills that cannot be read', exact: true }).click()
  await expect(page.getByText('Check the project\'s approved base branch, credentials and skill files.', { exact: true })).toBeVisible()
  await expect(page.getByText(/Agents do not receive this skill/)).toHaveCount(0)
  await expect(page.getByRole('button', { name: /^Edit/ })).toHaveCount(0)

  // One pane at a time: the message takes the keyboard of the row it replaced.
  await page.setViewportSize({ width: 390, height: 844 })
  await page.getByRole('button', { name: 'All skills', exact: true }).click()
  await page.getByRole('link', { name: 'Skills that cannot be read', exact: true }).press('Enter')
  const message = page.getByRole('heading', { name: 'The skills of this project cannot be read', exact: true })
  await expect(message).toBeVisible()
  await expect.poll(() => message.evaluate(heading => !!document.activeElement?.contains(heading) && document.activeElement !== document.body)).toBe(true)
})

isolatedWorkspaceTest('a skill saved in an editor left with Back is read again', async ({ page, workspace }) => {
  await useRelayForHttpMocks(page)
  await readingSkills(workspace)
  await page.setViewportSize({ width: 1280, height: 800 })
  await authenticateWorkspace(page, '/skills')
  const reader = page.getByRole('article', { name: 'reading', exact: true })
  await reader.getByRole('button', { name: 'probe.mjs', exact: true }).click()
  await expect(reader).toContainText('probe = 1')
  await page.getByRole('link', { name: 'reading', exact: true }).click()
  await expect(page).toHaveURL(/\/skills\/global\/reading$/)
  await page.getByRole('button', { name: 'Edit reading', exact: true }).click()
  await openFile(page, 'probe.mjs')
  // As long as before: nothing in the list tells that it changed.
  await page.getByLabel('Supporting file content').fill('export const probe = 2\n')
  await page.getByRole('button', { name: 'Save skill', exact: true }).click()
  await expect(page.getByRole('dialog', { name: 'Edit skill' })).toContainText('All changes saved')
  await page.goBack()
  await expect(page.getByRole('dialog')).toHaveCount(0)
  await expect(reader).toContainText('probe = 2')
})

isolatedWorkspaceTest('a skill found from the keyboard takes the keyboard', async ({ page, workspace }) => {
  await readingSkills(workspace)
  await page.setViewportSize({ width: 1280, height: 800 })
  await authenticateWorkspace(page, '/projects')
  await expect(page.getByRole('heading', { name: 'Projects', exact: true })).toBeVisible()
  await page.keyboard.press('ControlOrMeta+k')
  await page.getByRole('combobox').fill('writing')
  await expect(page.getByRole('option', { name: /^writing/ })).toBeVisible()
  await page.keyboard.press('Enter')
  await expect(page).toHaveURL(/\/skills\/global\/writing$/)
  await expect(page.getByRole('article', { name: 'writing', exact: true }).getByRole('heading', { name: 'writing', exact: true }).first()).toBeFocused()
})

isolatedWorkspaceTest('an editor still reading its skill is left without a question', async ({ page, workspace }) => {
  await useRelayForHttpMocks(page)
  await readingSkills(workspace)
  await page.setViewportSize({ width: 1280, height: 800 })
  await authenticateWorkspace(page, '/skills/global/writing')
  await page.getByRole('link', { name: 'reading', exact: true }).click()
  await expect(page.getByRole('article', { name: 'reading', exact: true })).toContainText('Follow')
  let asleep = true
  await page.route(/\/skills\/global\/reading\/bundle/, route => asleep
    ? route.fulfill({ status: 503, json: { error: 'The disk is asleep.' } })
    : route.continue())
  await page.getByRole('button', { name: 'Edit reading', exact: true }).click()
  const editor = page.getByRole('dialog', { name: 'Edit skill' })
  await expect(editor.getByRole('alert')).toHaveText('This skill could not be read. The disk is asleep.')
  await expect(editor.getByLabel('Skill name', { exact: true })).toHaveCount(0)
  await expect(editor).not.toContainText('All changes saved')
  await expect(editor.getByRole('button', { name: 'Save skill', exact: true })).toBeDisabled()
  await page.keyboard.press('ControlOrMeta+s')
  await expect(editor.getByRole('alert')).toHaveText('This skill could not be read. The disk is asleep.')
  await expect(editor).not.toContainText('0 files')
  asleep = false
  await editor.getByRole('button', { name: 'Try again', exact: true }).press('Enter')
  await expect(editor).toContainText('All changes saved')
  await expect(editor.getByRole('button', { name: 'Close dialog', exact: true })).toBeFocused()
  await page.keyboard.press('Enter')
  await expect(editor).toHaveCount(0)

  asleep = true
  await page.getByRole('button', { name: 'Edit reading', exact: true }).click()
  await expect(editor.getByRole('alert')).toBeVisible()
  await page.goBack()
  await expect(page.getByRole('dialog')).toHaveCount(0)
  await expect(page).toHaveURL(/\/skills\/global\/writing$/)

  // On a phone, the files of the skill come first, at once or after another try.
  await page.setViewportSize({ width: 390, height: 844 })
  await page.goto(workspacePath('/skills/global/reading'))
  await page.getByRole('button', { name: 'Edit reading', exact: true }).click()
  await expect(editor.getByRole('alert')).toBeVisible()
  asleep = false
  await editor.getByRole('button', { name: 'Try again', exact: true }).click()
  await expect(row(page, 'probe.mjs')).toBeVisible()
})

isolatedWorkspaceTest('a skill that needs attention says so in the list and keeps its description', async ({ page, workspace }) => {
  await useRelayForHttpMocks(page)
  await readingSkills(workspace)
  const listed = await workspace.api('/api/skills')
  const writing = listed.find((item: { name: string }) => item.name === 'writing')
  const unnamed = {
    ...writing,
    name: 'My Copy',
    description: 'Invalid skill',
    content: '',
    valid: false,
    error: 'Use a skill name with lowercase letters, numbers, and hyphens.',
  }
  const copied = {
    ...writing,
    name: 'writing-copy',
    valid: false,
    error: 'SKILL.md names this skill “writing”, but its folder is “writing-copy”. Use one name for both.',
  }
  await page.route(/\/api\/skills$/, route => route.fulfill({ json: [...listed, unnamed, copied] }))
  await page.setViewportSize({ width: 1280, height: 800 })
  await authenticateWorkspace(page, '/skills')
  const row = page.getByRole('link', { name: 'My Copy', exact: true })
  await expect(row).toHaveAccessibleDescription('Needs attention')
  await row.click()
  const refused = page.getByRole('article', { name: 'My Copy', exact: true })
  await expect(refused.getByRole('alert').first()).toContainText('Use a skill name with lowercase letters')
  await expect(refused).not.toContainText('no instructions yet')
  await page.getByRole('link', { name: 'writing-copy', exact: true }).click()
  const reader = page.getByRole('article', { name: 'writing-copy', exact: true })
  await expect(reader.getByRole('alert').first()).toContainText('Use one name for both.')
  await expect(reader).toContainText('Turn commits into news')
  await expect(reader.getByTestId('skill-agents')).toHaveCount(0)
})

isolatedWorkspaceTest('going back from the editor asks before losing changes, then closes it', async ({ page, workspace }) => {
  await useRelayForHttpMocks(page)
  await readingSkills(workspace)
  await page.setViewportSize({ width: 1280, height: 800 })
  await authenticateWorkspace(page, '/skills')
  await page.getByRole('link', { name: 'reading', exact: true }).click()
  await page.getByRole('link', { name: 'writing', exact: true }).click()
  await page.getByRole('button', { name: 'Edit writing', exact: true }).click()
  const editor = page.getByRole('dialog', { name: 'Edit skill' })
  await editor.getByLabel('Skill content').fill(manifest('writing', 'Not saved yet'))
  await page.goBack()
  const question = page.getByRole('dialog', { name: 'Discard unsaved changes?' })
  await question.getByRole('button', { name: 'Keep editing', exact: true }).click()
  await expect(page).toHaveURL(/\/skills\/global\/writing$/)
  await expect(editor.getByLabel('Skill content')).toHaveValue(/Not saved yet/)

  await page.goBack()
  await question.getByRole('button', { name: 'Discard changes', exact: true }).click()
  await expect(page).toHaveURL(/\/skills\/global\/reading$/)
  await expect(page.getByRole('dialog')).toHaveCount(0)
  await expect(page.getByRole('article', { name: 'reading', exact: true }).getByRole('heading', { name: 'reading', exact: true })).toBeFocused()

  // What is being written is not offered to discard.
  await page.getByRole('link', { name: 'writing', exact: true }).click()
  await page.getByRole('button', { name: 'Edit writing', exact: true }).click()
  await editor.getByLabel('Skill content').fill(manifest('writing', 'Being saved'))
  const saving = Promise.withResolvers<void>()
  await page.route(/\/skills\/global\/writing\/bundle$/, async (route) => {
    if (route.request().method() === 'POST')
      await saving.promise
    await route.continue()
  })
  try {
    await editor.getByRole('button', { name: 'Save skill', exact: true }).click()
    await page.goBack()
    await expect(page.locator('.toast')).toContainText('Something is still being saved')
    await expect(question).toHaveCount(0)
    await expect(page).toHaveURL(/\/skills\/global\/writing$/)
  }
  finally {
    saving.resolve()
  }

  await expect(editor.getByText('All changes saved')).toBeVisible()
  await page.goBack()
  await expect(page).toHaveURL(/\/skills\/global\/reading$/)
  await expect(page.getByRole('article', { name: 'reading', exact: true }).getByRole('heading', { name: 'reading', exact: true })).toBeFocused()

  // Nothing to lose: it closes at once.
  await page.getByRole('button', { name: 'Edit reading', exact: true }).click()
  await expect(editor.getByLabel('Skill content')).toBeVisible()
  await page.goBack()
  await expect(page).toHaveURL(/\/skills$/)
  await expect(page.getByRole('dialog')).toHaveCount(0)
})

isolatedWorkspaceTest('the skill being read stays when another one comes before it', async ({ page, workspace }) => {
  await readingSkills(workspace)
  await page.setViewportSize({ width: 1280, height: 800 })
  await authenticateWorkspace(page, '/skills')
  const reader = page.getByRole('article', { name: 'reading', exact: true })
  const file = reader.getByRole('button', { name: 'probe.mjs', exact: true })
  await file.click()
  await expect(reader).toContainText('export const probe = 1')
  await workspace.api('/api/skills/global/audit/bundle', 'POST', { base: null, changes: [{ op: 'write', path: 'SKILL.md', content: manifest('audit', 'Comes first') }] })
  await page.evaluate(() => window.dispatchEvent(new Event('online')))
  await expect(page.getByRole('link', { name: 'audit', exact: true })).toBeVisible()
  await expect(file).toHaveAttribute('aria-pressed', 'true')
  await expect(file).toBeFocused()
})

isolatedWorkspaceTest('the next skill takes the keyboard when the one shown first is gone', async ({ page, workspace }) => {
  await readingSkills(workspace)
  await page.setViewportSize({ width: 1280, height: 800 })
  await authenticateWorkspace(page, '/skills')
  await page.getByRole('article', { name: 'reading', exact: true }).getByRole('button', { name: 'probe.mjs', exact: true }).click()
  await workspace.api('/api/skills/global/reading', 'DELETE')
  await page.evaluate(() => window.dispatchEvent(new Event('online')))
  const next = page.getByRole('article', { name: 'review', exact: true })
  await expect(next).toBeVisible()
  await expect(next.getByRole('heading', { name: 'review', exact: true })).toBeFocused()
})

isolatedWorkspaceTest('a phone leaves a skill whose list cannot be read', async ({ page, workspace }) => {
  await useRelayForHttpMocks(page)
  await readingSkills(workspace)
  await page.setViewportSize({ width: 390, height: 844 })
  let failing = true
  await page.route(/\/api\/skills$/, route => failing ? route.fulfill({ status: 503, json: { error: 'The disk is asleep.' } }) : route.continue())
  await authenticateWorkspace(page, '/skills/global/reading')
  await expect(page.getByRole('alert')).toContainText('The disk is asleep.')
  await page.getByRole('link', { name: 'All skills', exact: true }).click()
  await expect(page).toHaveURL(/\/skills$/)
  await expect(page.getByRole('heading', { name: 'Skills', exact: true, level: 1 })).toBeVisible()
  failing = false
  await page.getByRole('button', { name: 'Try again', exact: true }).click()
  await expect(page.getByRole('link', { name: 'reading', exact: true })).toBeVisible()

  // The list keeps the dock, however its address is written; a skill takes the whole phone.
  const dock = page.getByRole('navigation', { name: 'Quick navigation' })
  await page.goto(workspacePath('/skills/'))
  await expect(page.getByRole('link', { name: 'reading', exact: true })).toBeVisible()
  await expect(dock).toBeVisible()
  await page.getByRole('link', { name: 'reading', exact: true }).click()
  await expect(page.getByRole('article', { name: 'reading', exact: true })).toBeVisible()
  await expect(dock).toHaveCount(0)
})

isolatedWorkspaceTest('a late failure leaves a file that was read, and a folder leads to its first file', async ({ page, workspace }) => {
  await useRelayForHttpMocks(page)
  await workspace.api('/api/skills/global/slow/bundle', 'POST', {
    base: null,
    changes: [
      { op: 'write', path: 'SKILL.md', content: `${manifest('slow', 'Slow files')}\nSee [the notes](notes/).\n` },
      { op: 'write', path: 'notes/a.md', content: 'The first note.' },
      { op: 'write', path: 'z.md', content: 'The last file.' },
    ],
  })
  const late = Promise.withResolvers<void>()
  let reads = 0
  await page.route(/\/skills\/global\/slow\/file\?path=notes/, async (route) => {
    if (++reads > 1)
      return route.continue()
    await late.promise
    return route.fulfill({ status: 503, json: { error: 'Too late.' } })
  })
  await authenticateWorkspace(page, '/skills/global/slow')
  const reader = page.getByRole('article', { name: 'slow', exact: true })
  const note = reader.getByRole('button', { name: 'notes/a.md', exact: true })
  await expect(note).toBeVisible()
  try {
    await reader.getByRole('link', { name: 'the notes', exact: true }).press('Enter')
    await expect(note).toBeFocused()
    await expect(page.locator('.toast')).toHaveCount(0)

    await note.click()
    await expect.poll(() => reads).toBe(1)
    await reader.getByRole('button', { name: 'z.md', exact: true }).click()
    await expect(reader).toContainText('The last file.')
    await note.click()
    await expect(reader).toContainText('The first note.')
    const failed = page.waitForResponse(response => response.status() === 503)
    late.resolve()
    await failed
  }
  finally {
    late.resolve()
  }

  // Leave the page the time to show what the answer should not bring.
  await page.evaluate(() => new Promise(resolve => setTimeout(resolve, 300)))
  await expect(reader).toContainText('The first note.')
  await expect(reader.getByRole('alert')).toHaveCount(0)
})

isolatedWorkspaceTest('a link to a section of another file waits for it, and closing the editor keeps the place', async ({ page, workspace }) => {
  await useRelayForHttpMocks(page)
  const guide = `# Guide\n\n${'Read on.\n\n'.repeat(60)}## Usage\n\nShip it.\n\n${'And on.\n\n'.repeat(60)}`
  await workspace.api('/api/skills/global/guided/bundle', 'POST', {
    base: null,
    changes: [
      { op: 'write', path: 'SKILL.md', content: `${manifest('guided', 'Follow the guide')}\nSee [its usage](guide.md#usage).\n` },
      { op: 'write', path: 'guide.md', content: guide },
    ],
  })
  let answer = Promise.withResolvers<void>()
  await page.route(url => url.pathname.endsWith('/skills/global/guided/file') && url.searchParams.get('path') === 'guide.md', async (route) => {
    await answer.promise
    await route.continue()
  })
  await page.setViewportSize({ width: 1280, height: 800 })
  await authenticateWorkspace(page, '/skills/global/guided')
  const reader = page.getByRole('article', { name: 'guided', exact: true })
  const link = reader.getByRole('link', { name: 'its usage', exact: true })
  const settle = () => page.evaluate(() => new Promise(resolve => setTimeout(resolve, 300)))
  try {
    await link.click()
    await expect(reader).toContainText('Loading guide.md…')
    await page.getByRole('link', { name: 'review', exact: true }).click()
    await expect(page.getByRole('article', { name: 'review', exact: true })).toBeVisible()
    const late = page.waitForResponse(response => response.url().includes('/guided/file') && response.url().includes('guide.md'))
    answer.resolve()
    await late
    await settle()
    await expect(page.locator('.toast')).toHaveCount(0)

    // An edit made meanwhile lists the files again: the section still comes once its file is there.
    answer = Promise.withResolvers()
    await page.getByRole('link', { name: 'guided', exact: true }).click()
    await link.click()
    await expect(reader).toContainText('Loading guide.md…')
    const { revision } = await workspace.api('/api/skills/global/guided/bundle')
    await workspace.api('/api/skills/global/guided/bundle', 'POST', { base: revision, changes: [{ op: 'write', path: 'more.md', content: 'More.' }] })
    await page.evaluate(() => window.dispatchEvent(new Event('online')))
    await expect(reader.getByRole('button', { name: 'more.md', exact: true })).toBeVisible()
  }
  finally {
    answer.resolve()
  }

  const section = reader.getByRole('heading', { name: 'Usage', exact: true })
  await expect(section).toBeFocused()
  await expect(section).toBeInViewport()
  await expect(page.locator('.toast')).toHaveCount(0)

  // Closed without a change, the editor gives back the page where it was.
  const top = () => section.evaluate(element => Math.round(element.getBoundingClientRect().top))
  const before = await top()
  await page.getByRole('button', { name: 'Edit guided', exact: true }).evaluate(button => (button as HTMLElement).focus({ preventScroll: true }))
  await page.keyboard.press('Enter')
  const editor = page.getByRole('dialog', { name: 'Edit skill' })
  await expect(editor.getByLabel('Skill content')).toBeVisible()
  const listed = page.waitForResponse(/\/skills\/global\/guided\/bundle$/)
  await page.keyboard.press('Escape')
  await expect(editor).toHaveCount(0)
  await listed
  await settle()
  expect(Math.abs(await top() - before)).toBeLessThanOrEqual(2)

  // So does an edit of another file, while this one is read again.
  await section.focus()
  answer = Promise.withResolvers()
  try {
    const { revision } = await workspace.api('/api/skills/global/guided/bundle')
    await workspace.api('/api/skills/global/guided/bundle', 'POST', { base: revision, changes: [{ op: 'write', path: 'zebra.md', content: 'Last.' }] })
    await page.evaluate(() => window.dispatchEvent(new Event('online')))
    await expect(reader.getByRole('button', { name: 'zebra.md', exact: true })).toBeVisible()
    await settle()
    await expect(section).toBeFocused()
    // A new file may take a line of its own above, never the length of the page.
    expect(Math.abs(await top() - before)).toBeLessThanOrEqual(60)
  }
  finally {
    answer.resolve()
  }

  await settle()
  await expect(section).toBeFocused()
  expect(Math.abs(await top() - before)).toBeLessThanOrEqual(60)
})

isolatedWorkspaceTest('a short window reaches the whole message of a skill that is not here', async ({ page }) => {
  await page.setViewportSize({ width: 320, height: 256 })
  await authenticateWorkspace(page, '/skills/global/gone')
  const title = page.getByRole('heading', { name: 'This skill is not here', exact: true })
  await expect(title).toBeAttached()
  // Scrolled to its start, the pane shows what comes before the title too.
  const hidden = await title.evaluate((heading) => {
    let pane = heading.parentElement!
    while (getComputedStyle(pane).overflowY !== 'auto')
      pane = pane.parentElement!
    pane.scrollTop = 0
    return pane.getBoundingClientRect().top - pane.firstElementChild!.getBoundingClientRect().top
  })
  expect(hidden).toBeLessThanOrEqual(1)
})

isolatedWorkspaceTest('a folder without SKILL.md names the only file it has', async ({ page, workspace }) => {
  await useRelayForHttpMocks(page)
  await readingSkills(workspace)
  const listed = await workspace.api('/api/skills')
  const bundle = await workspace.api('/api/skills/global/writing/bundle')
  await page.route(/\/api\/skills$/, route => route.fulfill({
    json: listed.map((item: { name: string }) => item.name === 'writing'
      ? {
          ...item,
          content: '',
          valid: false,
          error: 'SKILL.md is missing.',
        }
      : item),
  }))
  await page.route(/\/skills\/global\/writing\/bundle$/, route => route.fulfill({
    json: { ...bundle, files: [{ ...bundle.files[0], path: 'skill.md' }] },
  }))
  await page.route(url => url.pathname.endsWith('/skills/global/writing/file'), route => route.fulfill({ json: { path: 'skill.md', content: 'Nearly there.', encoding: 'utf-8' } }))
  await authenticateWorkspace(page, '/skills/global/writing')
  const reader = page.getByRole('article', { name: 'writing', exact: true })
  await expect(reader.getByRole('alert')).toContainText('SKILL.md is missing.')
  await reader.getByRole('button', { name: 'skill.md', exact: true }).click()
  await expect(reader).toContainText('Nearly there.')
})

isolatedWorkspaceTest('an imported skill opens before the list that names it', async ({ page, workspace }) => {
  await useRelayForHttpMocks(page)
  await readingSkills(workspace)
  const { revision } = await workspace.api('/api/skills/global/writing/bundle')
  const archive = await workspace.api(`/api/skills/global/writing/archive?offset=0&revision=${revision}`)
  await workspace.api('/api/skills/global/writing', 'DELETE')
  await authenticateWorkspace(page, '/skills')
  await expect(page.getByRole('link', { name: 'reading', exact: true })).toBeVisible()
  await page.getByRole('button', { name: 'Import', exact: true }).click()
  await page.getByLabel('Skill archive').setInputFiles({ name: 'writing.zip', mimeType: 'application/zip', buffer: Buffer.from(archive.content, 'base64') })
  const list = Promise.withResolvers<void>()
  await page.route(/\/api\/skills$/, async (route) => {
    await list.promise
    await route.continue()
  })
  try {
    await page.getByRole('button', { name: 'Import skill', exact: true }).click()
    await page.getByRole('dialog', { name: 'Edit skill' }).getByRole('button', { name: 'Close', exact: true }).click()
    await expect(page).toHaveURL(/\/skills\/global\/writing$/)
    await expect(page.getByText('Loading writing…', { exact: true })).toBeVisible()
    await expect(page.getByText('This skill is not here')).toHaveCount(0)
  }
  finally {
    list.resolve()
  }

  await expect(page.getByRole('article', { name: 'writing', exact: true })).toBeVisible()
})

isolatedWorkspaceTest('going back during an import still shows how it ends', async ({ page, workspace }) => {
  await useRelayForHttpMocks(page)
  await readingSkills(workspace)
  const { revision } = await workspace.api('/api/skills/global/writing/bundle')
  const archive = await workspace.api(`/api/skills/global/writing/archive?offset=0&revision=${revision}`)
  await workspace.api('/api/skills/global/writing', 'DELETE')
  await page.setViewportSize({ width: 1280, height: 800 })
  await authenticateWorkspace(page, '/skills')
  await page.getByRole('link', { name: 'reading', exact: true }).click()
  await expect(page).toHaveURL(/\/skills\/global\/reading$/)
  await page.getByRole('button', { name: 'Import', exact: true }).click()
  await page.getByLabel('Skill archive').setInputFiles({ name: 'writing.zip', mimeType: 'application/zip', buffer: Buffer.from(archive.content, 'base64') })
  const answer = Promise.withResolvers<void>()
  await page.route(/\/api\/skills\/import$/, async (route) => {
    await answer.promise
    await route.continue()
  })
  const dialog = page.getByRole('dialog', { name: 'Import a skill' })
  try {
    await page.getByRole('button', { name: 'Import skill', exact: true }).click()
    await expect(dialog).toContainText('Importing…')
    await page.goBack()
    await expect(page).toHaveURL(/\/skills$/)
    await expect(dialog).toBeVisible()
  }
  finally {
    answer.resolve()
  }

  await page.getByRole('dialog', { name: 'Edit skill' }).getByRole('button', { name: 'Close', exact: true }).click()
  await expect(page).toHaveURL(/\/skills\/global\/writing$/)
})

isolatedWorkspaceTest('a skill with many files shows the others on request', async ({ page, workspace }) => {
  await workspace.api('/api/skills/global/many/bundle', 'POST', {
    base: null,
    changes: [
      { op: 'write', path: 'SKILL.md', content: manifest('many', 'Many notes') },
      ...Array.from({ length: 29 }, (_, index) => ({ op: 'write', path: `notes/${index + 10}.md`, content: `Note ${index + 10}` })),
    ],
  })
  await authenticateWorkspace(page, '/skills/global/many')
  const files = page.getByRole('article', { name: 'many', exact: true }).getByRole('group', { name: 'Files' }).getByRole('button')
  await expect(files).toHaveCount(25)
  await files.filter({ hasText: 'Show all 30 files' }).press('Enter')
  await expect(files).toHaveCount(30)
  await expect(files.filter({ hasText: 'notes/33.md' })).toBeFocused()
})

isolatedWorkspaceTest('narrow windows show the skills or the one being read, and keep the keyboard', async ({ page, workspace }) => {
  await useRelayForHttpMocks(page)
  await readingSkills(workspace)
  await page.setViewportSize({ width: 900, height: 760 })
  await authenticateWorkspace(page, '/skills')
  const list = page.getByRole('region', { name: 'Skill list' })
  const row = list.getByRole('link', { name: 'reading', exact: true })
  await expect(row).toBeVisible()
  await expect(page.getByTestId('skill-reader')).toHaveCount(0)

  // "/" finds, the arrows reach the row, Enter reads it.
  await page.keyboard.press('/')
  await expect(list.getByRole('searchbox', { name: 'Find a skill' })).toBeFocused()
  await page.keyboard.type('before it ships')
  await expect(list.getByRole('link')).toHaveCount(1)
  await page.keyboard.press('ArrowDown')
  await expect(row).toBeFocused()
  await page.keyboard.press('Enter')
  const heading = page.getByRole('heading', { name: 'reading', exact: true, level: 1 })
  await expect(heading).toBeFocused()
  await expect(list).toBeHidden()

  // Widening brings the list back beside it; narrowing again keeps the skill.
  await page.setViewportSize({ width: 1440, height: 900 })
  await expect(list).toBeVisible()
  await expect(page.getByRole('heading', { name: 'reading', exact: true, level: 2 })).toBeFocused()
  await row.focus()
  await page.setViewportSize({ width: 900, height: 760 })
  await expect(heading).toBeFocused()

  await page.getByRole('link', { name: 'All skills', exact: true }).press('Enter')
  await expect(row).toBeFocused()
  await expect(page.getByTestId('skill-reader')).toHaveCount(0)
})

isolatedWorkspaceTest('a removal that ends after leaving the skill leaves the dialog of another one alone', async ({ page, workspace }) => {
  await useRelayForHttpMocks(page)
  await readingSkills(workspace)
  const answer = Promise.withResolvers<void>()
  await page.route(/\/skills\/global\/reading$/, async (route) => {
    if (route.request().method() !== 'DELETE')
      return route.continue()
    await answer.promise
    return route.fulfill({ status: 500, json: { error: 'The folder is read-only.' } })
  })
  await page.setViewportSize({ width: 1280, height: 800 })
  await authenticateWorkspace(page, '/skills/global/writing')
  await page.getByRole('link', { name: 'reading', exact: true }).click()
  const dialog = page.getByRole('dialog', { name: 'Remove this skill?' })
  const ask = async (name: string) => {
    await page.getByRole('button', { name: `More for ${name}`, exact: true }).click()
    await page.getByRole('menuitem', { name: `Delete ${name}`, exact: true }).click()
  }

  try {
    await ask('reading')
    await dialog.getByRole('button', { name: 'Remove skill', exact: true }).click()
    await expect(dialog.getByRole('button', { name: 'Removing…', exact: true })).toBeVisible()
    await page.goBack()
    await expect(page).toHaveURL(/\/skills\/global\/writing$/)
    await ask('writing')
    await expect(dialog).toContainText('“writing”')
    await expect(dialog.getByRole('button', { name: 'Remove skill', exact: true })).toBeVisible()
  }
  finally {
    answer.resolve()
  }

  await expect(page.locator('.toast')).toContainText('reading was not removed. The folder is read-only.')
  await expect(dialog).toContainText('“writing”')
  await expect(dialog.getByRole('alert')).toHaveCount(0)
})

isolatedWorkspaceTest('a skill that cannot be removed says so, and one that is gone leads back to the list', async ({ page, workspace }) => {
  await useRelayForHttpMocks(page)
  await readingSkills(workspace)
  let failing = true
  await page.route(/\/skills\/global\/reading$/, async (route) => {
    if (failing && route.request().method() === 'DELETE')
      return route.fulfill({ status: 500, json: { error: 'The folder is read-only.' } })
    return route.continue()
  })
  await authenticateWorkspace(page, '/skills/global/reading')
  const more = page.getByRole('button', { name: 'More for reading', exact: true })
  await more.click()
  const ink = await page.getByRole('menuitem', { name: 'Download .zip', exact: true }).evaluate(item => getComputedStyle(item).color)
  await expect(page.getByRole('menuitem', { name: 'Delete reading', exact: true })).not.toHaveCSS('color', ink)
  await page.keyboard.press('Escape')
  const ask = async () => {
    await more.click()
    await page.getByRole('menuitem', { name: 'Delete reading', exact: true }).click()
  }

  await ask()
  const dialog = page.getByRole('dialog', { name: 'Remove this skill?' })
  await dialog.getByRole('button', { name: 'Remove skill', exact: true }).click()
  await expect(dialog.getByRole('alert')).toContainText('The folder is read-only.')
  await dialog.getByRole('button', { name: 'Cancel', exact: true }).click()
  await expect(more).toBeFocused()
  await expect(page.getByRole('alert')).toHaveCount(0)

  failing = false
  await ask()
  await expect(dialog.getByRole('alert')).toHaveCount(0)
  await dialog.getByRole('button', { name: 'Remove skill', exact: true }).click()
  await expect(page).toHaveURL(/\/skills$/)
  await expect(page.getByRole('heading', { name: 'Skills', exact: true, level: 1 })).toBeFocused()
  await expect(page.getByRole('link', { name: 'reading', exact: true })).toHaveCount(0)

  await page.goto(workspacePath('/skills/global/reading'))
  await expect(page.getByRole('heading', { name: 'This skill is not here' })).toBeVisible()
  await page.getByRole('button', { name: 'All skills', exact: true }).click()
  await expect(page).toHaveURL(/\/skills$/)
})
