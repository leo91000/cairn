import { createApp } from 'vue'
import { installationRoute } from './api'
import {
  captureAccountDraftReturn,
  installationHost,
  rememberAccountDraftReturn,
} from './beacon-location'
import { preloadBeaconAccount } from './beacon-session'
import BeaconApp from './BeaconApp.vue'
import { prepareDraftTransfer } from './draft-transfer'
import { workspaceRouter } from './router'
import DraftTransfer from './views/DraftTransfer.vue'
import { startWebUpdates } from './web-update'
import { listenForDraftCleanup, reconcileWorkspaceDrafts } from './workspace-drafts'
import '@fontsource-variable/dm-sans/wght.css'
import '@fontsource-variable/manrope/wght.css'
import './styles/index.css'

// Retire private offline snapshots left by older clients, including on shared devices.
try {
  for (const key of Object.keys(localStorage)) {
    if (key.startsWith('cairn-reply-workspace:'))
      localStorage.removeItem(key)
  }
}
catch {
  // Storage may be disabled.
}

listenForDraftCleanup()
reconcileWorkspaceDrafts()
window.addEventListener('pageshow', reconcileWorkspaceDrafts)
document.addEventListener('visibilitychange', () => {
  if (document.visibilityState === 'visible')
    reconcileWorkspaceDrafts()
})
prepareDraftTransfer()
const accountDraftReturn = captureAccountDraftReturn()

const base = installationRoute && !installationHost ? `/installations/${installationRoute}/` : '/'
const router = workspaceRouter(base)
// Wait for Vue Router to initialize the entry, then keep the lookup across an early reload.
if (accountDraftReturn)
  rememberAccountDraftReturn(accountDraftReturn)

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
  const initialRead = installationRoute && window.location.pathname.startsWith(`${base}chats/`) ? preloadBeaconAccount() : undefined
  const app = createApp(BeaconApp, { accountDraftReturn, initialRead }).use(router)
  // A failed initial lazy import still needs the shell and its recovery notice.
  const mount = () => {
    app.mount('#app')
  }

  void router.isReady().then(mount, mount)
}
