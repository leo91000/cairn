import { createApp, h, ref } from 'vue'
import { createRouter, createWebHashHistory, RouterView } from 'vue-router'
import { state } from '../../apps/web/src/api'
import { provideDictations } from '../../apps/web/src/dictation-sessions'
import { phoneLayoutKey } from '../../apps/web/src/settings-paths'
import Chats from '../../apps/web/src/views/Chats.vue'
import { MAIN_AGENT_ID } from '../../packages/contracts/constants'
import '@fontsource-variable/dm-sans'
import '@fontsource-variable/manrope'
import '../../apps/web/src/styles/index.css'

const acp = new URLSearchParams(location.search).has('acp')
state.authenticated = true
state.agents.push({
  id: MAIN_AGENT_ID,
  name: 'Engineer',
  provider: acp ? 'acp' : 'codex',
  model: acp ? 'first/quick' : 'quick',
  reasoning: '',
  speed: acp ? '' : 'priority',
  timeoutMinutes: 45,
  access: {
    delegation: true,
    projects: null,
    skills: null,
    nodes: null,
  },
} as typeof state.agents[number])
state.projects.push({ id: 'project', name: 'Archive', baseBranch: 'main' } as typeof state.projects[number])

const router = createRouter({
  history: createWebHashHistory(),
  routes: [{ path: '/chats/:id?', component: Chats }],
})
const layout = matchMedia('(max-width: 640px)')
const phone = ref(layout.matches)
layout.addEventListener('change', () => {
  phone.value = layout.matches
})
createApp({
  setup() {
    provideDictations()
    return () => h(RouterView)
  },
}).provide(phoneLayoutKey, phone).use(router).mount('#app')
