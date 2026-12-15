import type { HookRuleSummary } from '../../../packages/contracts/generated/typescript/HookRuleSummary'
import type { InstallationSettings } from '../../../packages/contracts/generated/typescript/InstallationSettings'
import { ref, watch } from 'vue'
import { state } from './api'

// One short-lived preview per page. Never retain credentials, grants, audit
// events or rule definitions. Entering a page always checks the server again.
export const pageSession = ref(0)
const ttl = 30_000

function preview<T>() {
  let saved: { scope: string, value: T, expires: number } | undefined
  return {
    read(scope = '') {
      return saved?.scope === scope && saved.expires > Date.now() ? saved.value : undefined
    },
    save(value: T, scope = '') {
      saved = { value, scope, expires: Date.now() + ttl }
    },
    clear() {
      saved = undefined
    },
  }
}

export const rulePreview = preview<HookRuleSummary[]>()
export const installationPreview = preview<InstallationSettings>()

watch(() => [state.accountId, state.installationId, state.csrf, state.authenticated, state.signingOut, state.installationRole, state.installationUpdateRequired], () => {
  rulePreview.clear()
  installationPreview.clear()
  pageSession.value++
}, { flush: 'sync' })
