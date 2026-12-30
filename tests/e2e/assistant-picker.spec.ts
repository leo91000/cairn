import type { ViteDevServer } from 'vite'
import process from 'node:process'
import { expect, test } from '@playwright/test'
import vue from '@vitejs/plugin-vue'
import { createServer } from 'vite'

// Keep the actual picker and Vue catalog update, with no installation fixture.
let server: ViteDevServer
let origin: string

test.beforeAll(async () => {
  server = await createServer({
    configFile: false,
    root: process.cwd(),
    plugins: [vue(), {
      name: 'assistant-picker-test-page',
      configureServer(server) {
        server.middlewares.use(async (request, response, next) => {
          if (!request.url?.startsWith('/assistant-picker-fixture'))
            return next()
          const html = await server.transformIndexHtml('/assistant-picker-fixture', `
            <div id="app"></div>
            <script type="module">
              import { createApp, h, nextTick, ref } from 'vue'
              import AssistantPicker from '/apps/web/src/components/AssistantPicker.vue'
              import { modelCatalogs } from '/apps/web/src/models.ts'
              // Control catalog completion independently of the pointer sequence. The picker
              // loads every agent's catalog, and this page has no installation to answer.
              for (const catalog of Object.values(modelCatalogs))
                catalog.load = async () => {}
              window.populateCatalog = async () => {
                const shared = [{ reasoningEffort: 'low' }, { reasoningEffort: 'high' }]
                Object.assign(modelCatalogs.opencode.catalog, {
                  loaded: true,
                  models: [{
                    model: 'auto/ling-3-1-flash-free',
                    displayName: 'Ling 3.1 Flash Free',
                    defaultReasoningEffort: 'low',
                    supportedReasoningEfforts: shared,
                    routes: [
                      { model: 'opencode-go/ling-3.1-flash-free', providerName: 'OpenCode Go', supportedReasoningEfforts: [...shared, { reasoningEffort: 'max' }] },
                      { model: 'opencode/ling-3.1-flash-free', providerName: 'OpenCode Zen', supportedReasoningEfforts: shared }
                    ]
                  }]
                })
                await nextTick()
              }
              const params = new URLSearchParams(location.search)
              const acp = params.has('acp')
              const variant = params.get('variant')
              if (acp) {
                for (const catalog of Object.values(modelCatalogs)) {
                  catalog.checkConnection = async () => {}
                  catalog.connection.loaded = true
                  catalog.catalog.connected = true
                }
                Object.assign(modelCatalogs.acp.catalog, {
                  loaded: true,
                  models: [
                    { model: 'first/alpha', displayName: 'Work · Alpha', description: 'Gemini CLI · 0.74.1 · Firecracker · YOLO' },
                    { model: 'first/beta', displayName: 'Work · Beta', description: 'Gemini CLI · 0.74.1 · Firecracker · YOLO' },
                    { model: 'second/alpha', displayName: 'Home · Alpha', description: 'Vibe · 3.2.9 · Firecracker · YOLO' }
                  ]
                })
              }
              const model = ref(acp ? '' : 'auto/ling-3-1-flash-free')
              const reasoning = ref('')
              createApp({ render: () => h(AssistantPicker, {
                provider: acp ? 'acp' : 'opencode',
                inherit: acp && variant === 'pill',
                defaultModel: acp && variant === 'pill' ? 'first/alpha' : '',
                model: model.value,
                'onUpdate:model': value => model.value = value,
                reasoning: reasoning.value,
                'onUpdate:reasoning': value => reasoning.value = value,
                variant
              }) }).mount('#app')
            </script>`)
          response.setHeader('Content-Type', 'text/html')
          response.end(html)
        })
      },
    }],
    server: { host: '127.0.0.1', port: 0 },
  })
  await server.listen()
  origin = server.resolvedUrls!.local[0]
})

test.afterAll(async () => {
  await server?.close()
})

test('ACP requires an explicit instance in the editor and limits chat choices to that instance', async ({ page }) => {
  const picker = page.getByRole('button', { name: /^Agent, model, reasoning and speed/ })
  const dialog = page.getByRole('dialog', { name: 'Agent & model' })
  await page.goto(`${origin}assistant-picker-fixture?variant=field&acp`)
  await expect(picker).toHaveAccessibleName(/Choose an instance and model/)
  await picker.click()
  await expect(dialog.getByRole('radiogroup', { name: 'Reasoning' })).toHaveCount(0)
  await expect(dialog.getByRole('radio', { name: 'Work · Alpha' })).toHaveAttribute('aria-checked', 'false')
  await expect(dialog.getByRole('radio', { name: 'Home · Alpha' })).toHaveAccessibleDescription(/Vibe · 3.2.9/)
  await dialog.getByRole('radio', { name: 'Home · Alpha' }).click()
  await dialog.getByRole('button', { name: 'Close', exact: true }).click()
  await expect(picker).toHaveAccessibleName(/Home · Alpha/)

  await page.goto(`${origin}assistant-picker-fixture?variant=pill&acp`)
  await picker.click()
  await expect(dialog.getByRole('radiogroup', { name: 'Coding agent' }).getByRole('radio')).toHaveCount(1)
  await expect(dialog.getByRole('radio', { name: 'Work · Alpha' })).toHaveAttribute('aria-checked', 'true')
  await expect(dialog.getByRole('radio', { name: 'Home · Alpha' })).toHaveCount(0)
  await dialog.getByRole('radio', { name: 'Work · Beta' }).click()
  await dialog.getByRole('button', { name: 'Close', exact: true }).click()
  await expect(picker).toHaveAccessibleName(/Work · Beta/)
})

for (const variant of ['pill', 'field']) {
  test(`the ${variant} model picker opens when its catalog labels arrive during a click`, async ({ page }) => {
    await page.goto(`${origin}assistant-picker-fixture?variant=${variant}`)
    const picker = page.getByRole('button', { name: /^Agent, model, reasoning and speed/ })
    const label = picker.getByText('auto/ling-3-1-flash-free', { exact: true })
    await expect(label).toBeVisible()
    const bounds = (await label.boundingBox())!
    // Stay inside both the raw ID and display name as the catalog replaces the text.
    await page.mouse.move(bounds.x + 20, bounds.y + bounds.height / 2)
    await page.mouse.down()
    await page.evaluate('populateCatalog()')
    await expect(picker).toHaveAccessibleName(/Ling 3\.1 Flash Free/)
    await page.mouse.up()

    const dialog = page.getByRole('dialog', { name: 'Agent & model' })
    await expect(dialog).toBeVisible()
    const connection = dialog.getByRole('radiogroup', { name: 'Connection' })
    await expect(connection.getByRole('radio', { name: 'Auto', exact: true })).toHaveAttribute('aria-checked', 'true')
    await dialog.getByRole('button', { name: 'Close', exact: true }).click()
    await expect(picker).toBeFocused()
    await page.keyboard.press('Enter')
    await expect(dialog).toBeVisible()
  })
}

test('switching OpenCode routes keeps only reasoning levels supported by the destination', async ({ page }) => {
  await page.goto(`${origin}assistant-picker-fixture?variant=pill`)
  await page.evaluate('populateCatalog()')
  await page.getByRole('button', { name: /^Agent, model, reasoning and speed/ }).click()
  const connection = page.getByRole('radiogroup', { name: 'Connection' })
  const reasoning = page.getByRole('radiogroup', { name: 'Reasoning' })
  const go = connection.getByRole('radio', { name: /^OpenCode Go/ })

  for (const destination of [/^OpenCode Zen/, /^Auto$/]) {
    await go.click()
    await reasoning.getByRole('radio', { name: 'Max' }).click()
    await connection.getByRole('radio', { name: destination }).click()
    await expect(reasoning.getByRole('radio', { name: 'Low' })).toHaveAttribute('aria-checked', 'true')
    await expect(reasoning.getByRole('radio', { name: 'Max' })).toHaveCount(0)
  }

  await reasoning.getByRole('radio', { name: 'High' }).click()
  await go.click()
  await expect(reasoning.getByRole('radio', { name: 'High' })).toHaveAttribute('aria-checked', 'true')
})
