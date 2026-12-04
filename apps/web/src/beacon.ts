import { createApp } from 'vue'
import { installationRoute } from './api'
import {
  captureAccountDraftReturn,
  installationHost,
  rememberAccountDraftReturn,
  rememberWorkingDraft,
} from './beacon-location'
import BeaconApp from './BeaconApp.vue'
import { prepareDraftTransfer } from './draft-transfer'
import { captureLegacyDraft } from './legacy-draft-location'
import { workspaceRouter } from './router'
import DraftTransfer from './views/DraftTransfer.vue'
import { startWebUpdates } from './web-update'
import { activeWorkingDraftId, forgetRevokedAccountDrafts, listenForDraftCleanup } from './workspace-drafts'
import '@fontsource-variable/dm-sans/wght.css'
import '@fontsource-variable/manrope/wght.css'
import './styles/index.css'

captureLegacyDraft()
listenForDraftCleanup()
forgetRevokedAccountDrafts()
window.addEventListener('pageshow', forgetRevokedAccountDrafts)
document.addEventListener('visibilitychange', () => {
  if (document.visibilityState === 'visible')
    forgetRevokedAccountDrafts()
})
prepareDraftTransfer()
const accountDraftReturn = captureAccountDraftReturn()

const base = installationRoute && !installationHost ? `/installations/${installationRoute}/` : '/'
const router = workspaceRouter(base)
// Wait for Vue Router to initialize the entry, then keep the lookup across an early reload.
if (accountDraftReturn)
  rememberAccountDraftReturn(accountDraftReturn)
router.afterEach((_to, _from, failure) => {
  if (!failure && activeWorkingDraftId())
    rememberWorkingDraft(activeWorkingDraftId())
})

// The beacon account shell renders these pages outside the workspace.
if (!installationRoute) {
  router.addRoute({ path: '/claim', component: { render: () => null } })
  router.addRoute({ path: '/privacy', component: { render: () => null } })
}

if (window.location.pathname === '/browser/drafts' && installationHost) {
  createApp(DraftTransfer).mount('#app')
}
else {
  startWebUpdates(router)
  const app = createApp(BeaconApp, { accountDraftReturn }).use(router)
  // A failed initial lazy import still needs the shell and its recovery notice.
  const mount = () => {
    app.mount('#app')
  }

  void router.isReady().then(mount, mount)
}
