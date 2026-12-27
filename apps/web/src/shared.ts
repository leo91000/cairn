import { createApp } from 'vue'
import { notify } from './api'
import SharedConversationPage from './views/SharedConversationPage.vue'
import '@fontsource-variable/dm-sans/wght.css'
import '@fontsource-variable/manrope/wght.css'
import './styles/index.css'

// A viewer loads when it opens. After an update of Cairn or offline, say why it does not.
window.addEventListener('vite:preloadError', () => notify('This part of the page did not load. Reload the page to try again.'))

createApp(SharedConversationPage).mount('#app')
