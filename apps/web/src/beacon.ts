import { createApp } from 'vue'
import { installationRoute } from './api'
import { captureAccountDraftReturn, installationHost, rememberAccountDraftReturn } from './beacon-location'
import BeaconApp from './BeaconApp.vue'
import { prepareDraftTransfer } from './draft-transfer'
import { workspaceRouter } from './router'
import DraftTransfer from './views/DraftTransfer.vue'
import { startWebUpdates } from './web-update'
import { activeAccountDraftReturnId } from './workspace-drafts'
import '@fontsource-variable/dm-sans/wght.css'
import '@fontsource-variable/manrope/wght.css'
import './styles/index.css'

prepareDraftTransfer()
const accountDraftReturn = captureAccountDraftReturn()

const base = installationRoute && !installationHost ? `/installations/${installationRoute}/` : '/'
const router = workspaceRouter(base)
// Wait for Vue Router to initialize the entry, then keep the lookup across an early reload.
if (accountDraftReturn)
  rememberAccountDraftReturn(accountDraftReturn)
router.afterEach((_to, _from, failure) => {
  const id = activeAccountDraftReturnId()
  if (!failure && id)
    rememberAccountDraftReturn(id)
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
