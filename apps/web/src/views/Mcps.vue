<script setup lang="ts">
import type { McpView } from '../../../../packages/contracts/mcp'
import type { ConnectionHealth } from '../mcp-tools'
import {
  computed,
  nextTick,
  onMounted,
  ref,
} from 'vue'
import { useRoute, useRouter } from 'vue-router'
import {
  listKnown,
  listStatus,
  notify,
  refreshAgentList,
  state,
} from '../api'
import AgentAvatar from '../components/AgentAvatar.vue'
import Empty from '../components/Empty.vue'
import Icon from '../components/Icon.vue'
import McpAddDialog from '../components/McpAddDialog.vue'
import McpMark from '../components/McpMark.vue'
import ResourceListStatus from '../components/ResourceListStatus.vue'
import UiAlert from '../components/UiAlert.vue'
import UiButton from '../components/UiButton.vue'
import UiHelp from '../components/UiHelp.vue'
import UiSegments from '../components/UiSegments.vue'
import {
  ChevronRight,
  KeyRound,
  LoaderCircle,
  LogIn,
  Plus,
  RefreshCw,
  Search,
  TriangleAlert,
} from '../icons'
import {
  oauthMessages,
  signIn,
  testConnection,
  useCurrentMcpPage,
} from '../mcp-actions'
import {
  agentsWithAccess,
  checkedLabel,
  connectionFix,
  connectionHealth,
  credentialsReason,
  enabledToolCount,
  endpointLabel,
  fixLabel,
  fixSection,
  needsAttention,
} from '../mcp-tools'
import { keepFocusOn, useSteadyFocus } from '../navigation-focus'
import { relativeTime } from '../time'

type Filter = 'all' | 'attention' | 'connected' | 'off'

const route = useRoute()
const router = useRouter()
const stillOnPage = useCurrentMcpPage()
const query = ref('')
const filter = ref<Filter>('all')
const error = ref('')
const adding = ref(false)
const heading = ref<HTMLElement>()
const busy = ref<Record<string, 'test' | 'connect'>>({})
// A server that is fixed, or breaks, gets a new row in another section.
useSteadyFocus((held) => {
  const server = held.closest<HTMLElement>('[data-mcp]')?.dataset.mcp
  return server ? () => document.querySelector<HTMLElement>(`[data-mcp="${CSS.escape(server)}"] a`) ?? heading.value : undefined
})

const healthLabels: Record<ConnectionHealth, string> = {
  'error': 'Connection error',
  'sign-in': 'Sign in required',
  'credentials': 'Credentials required',
  'untested': 'Not tested',
  'connected': 'Connected',
  'off': 'Off',
}
const healthTones: Record<ConnectionHealth, string> = {
  'error': 'text-danger',
  'sign-in': 'text-warning',
  'credentials': 'text-warning',
  'untested': 'text-muted',
  'connected': 'text-success',
  'off': 'text-muted',
}

function matches(connection: McpView) {
  const text = query.value.trim().toLowerCase()
  if (!text)
    return true
  const haystack = [connection.name, connection.url, connection.command, ...connection.args, ...connection.tools.map(tool => tool.name)]
  return haystack.some(value => value.toLowerCase().includes(text))
}

const counts = computed(() => ({
  all: state.mcps.length,
  attention: state.mcps.filter(needsAttention).length,
  connected: state.mcps.filter(item => connectionHealth(item) === 'connected').length,
  off: state.mcps.filter(item => !item.enabled).length,
}))
const filters = computed(() => [
  { value: 'all' as const, label: 'All', count: counts.value.all },
  { value: 'attention' as const, label: 'Needs you', count: counts.value.attention },
  { value: 'connected' as const, label: 'Connected', count: counts.value.connected },
  { value: 'off' as const, label: 'Off', count: counts.value.off },
])
const visible = computed(() => state.mcps.filter(matches))
const sections = computed(() => [
  { key: 'attention', title: 'Needs you', items: visible.value.filter(needsAttention) },
  { key: 'connected', title: 'Ready', items: visible.value.filter(item => connectionHealth(item) === 'connected') },
  { key: 'off', title: 'Off', items: visible.value.filter(item => !item.enabled) },
].filter(section => section.items.length && (filter.value === 'all' || filter.value === section.key)))

onMounted(() => {
  void refreshAgentList().catch(() => {})
  const message = oauthMessages[String(route.query.oauth ?? '')]
  if (message)
    notify(message)
  if (route.query.oauth)
    void router.replace({ query: {} })
})

// The first server replaces the invitation the dialog was opened from.
let addOpener: HTMLElement | undefined

function add(event: MouseEvent) {
  addOpener = event.currentTarget as HTMLElement
  adding.value = true
}

function focusAfterAdd() {
  return addOpener?.isConnected ? undefined : heading.value
}

async function run(item: McpView, kind: 'test' | 'connect', event: MouseEvent) {
  const button = event.currentTarget as HTMLElement
  busy.value[item.id] = kind
  error.value = ''
  try {
    if (kind === 'connect')
      await signIn(item.id, item.revision, stillOnPage)
    else
      await testConnection(item.id, item.revision)
  }
  catch (e) {
    error.value = (e as Error).message
  }
  finally {
    delete busy.value[item.id]
    await nextTick()
    // The button was disabled meanwhile, and a server that answers leaves this group with it.
    const row = document.querySelector<HTMLElement>(`[data-mcp="${CSS.escape(item.id)}"] a`)
    keepFocusOn(button, row ?? heading.value)
  }
}

function reason(item: McpView) {
  const health = connectionHealth(item)
  if (health === 'sign-in')
    return item.error || `Sign in to ${item.name} so agents can discover and call its tools.`
  if (health === 'untested')
    return 'Test the connection to discover its tools.'
  if (health === 'credentials')
    return credentialsReason(item)

  const when = item.checkedAt ? ` · ${relativeTime(item.checkedAt)}` : ''
  return `${item.error || 'The connection failed.'}${when}`
}

const agentsOf = (item: McpView) => agentsWithAccess(state.agents, item)

function openFixSettings(item: McpView) {
  const fix = connectionFix(item)
  const oauthSettings = fix === 'oauth-settings' ? '1' : undefined
  return router.push({ path: `/mcps/${item.id}`, query: { section: fixSection(fix), oauthSettings } })
}
</script>

<template>
  <div class="page-heading mb-7 flex flex-wrap items-end justify-between gap-4 phone:mb-5 phone:items-center">
    <div class="flex items-center gap-1.5">
      <h1 ref="heading" tabindex="-1" class="outline-none">
        MCP servers
      </h1>
      <UiHelp about="MCP servers" text="Tools your agents can call. Each agent sees only the servers and tools you grant it." />
    </div>
    <UiButton variant="primary" aria-label="Add MCP" @click="add">
      <Icon :name="Plus" :size="16" /><span class="phone:hidden">Add MCP</span>
    </UiButton>
  </div>
  <UiAlert v-if="error" class="mb-4">
    {{ error }}
  </UiAlert>

  <ResourceListStatus kind="mcps" />
  <ResourceListStatus v-if="listStatus.mcps.phase !== 'error'" kind="agents" errors-only />
  <template v-if="state.mcps.length">
    <div class="mb-4 flex flex-wrap items-center gap-2.5">
      <label class="search-field flex h-9 w-75 phone:h-11 flex-row max-w-full items-center gap-2 rounded-lg border border-line bg-raised px-3 text-subtle phone:w-full">
        <Icon :name="Search" :size="15" /><input
          v-model="query"
          class="min-w-0 flex-1 bg-transparent text-sm text-ink outline-none"
          aria-label="Search MCP servers"
          placeholder="Search name, URL or tool"
        >
      </label>
      <UiSegments
        v-model="filter"
        label="Show"
        :options="filters"
        compact
        class="phone:[&>button]:min-h-11"
      />
    </div>

    <div v-if="sections.length" class="@container grid grid-cols-1 gap-6">
      <section v-for="section in sections" :key="section.key" :aria-labelledby="`mcps-${section.key}`">
        <div class="mb-2 grid grid-cols-[minmax(0,1fr)_150px_150px_170px_20px] items-end gap-5 px-4.5 text-[13px] text-muted @max-[820px]:grid-cols-1">
          <h2 :id="`mcps-${section.key}`" class="-ml-4.5 text-base! font-bold! text-ink">
            {{ section.title }} <span class="ml-1 text-[13px] font-medium text-muted">{{ section.items.length }}</span>
          </h2>
          <template v-if="section.key === 'connected'">
            <span class="@max-[820px]:hidden">Tools enabled</span><span class="@max-[820px]:hidden">Agents</span><span class="@max-[820px]:hidden">Health</span>
          </template>
        </div>
        <div class="overflow-hidden rounded-[20px] border border-line bg-surface">
          <article
            v-for="item in section.items"
            :key="item.id"
            class="mcp-row relative grid min-h-17 items-center gap-x-5 gap-y-2 border-b border-line px-4.5 py-3.5 last:border-b-0 hover:bg-hover"
            :class="[
              section.key === 'attention' ? 'grid-cols-[minmax(0,1fr)_auto_20px] @max-[820px]:grid-cols-[minmax(0,1fr)_20px]' : 'grid-cols-[minmax(0,1fr)_150px_150px_170px_20px] @max-[820px]:grid-cols-[minmax(0,1fr)_20px]',
              connectionHealth(item) === 'error' ? 'bg-[linear-gradient(90deg,color-mix(in_srgb,var(--color-coral)_7%,transparent),transparent_60%)]' : '',
            ]"
            :data-health="connectionHealth(item)"
            :data-mcp="item.id"
          >
            <div class="flex min-w-0 items-center gap-3.5 @max-[820px]:items-start">
              <McpMark
                :name="item.name"
                :identity="item.id"
                :size="38"
                :muted="!item.enabled"
              />
              <div class="min-w-0">
                <RouterLink :to="`/mcps/${item.id}`" class="block truncate text-sm font-bold text-ink after:absolute after:inset-0 after:z-1 after:content-['']" :class="!item.enabled ? 'text-muted' : ''">
                  {{ item.name }}
                </RouterLink>
                <p class="mt-0.5 flex min-w-0 items-center gap-1.5 text-2xs text-muted">
                  <span class="truncate font-mono">{{ endpointLabel(item) }}</span>
                  <span class="shrink-0 text-subtle phone:hidden">·</span>
                  <span class="shrink-0 phone:hidden">{{ item.transport === 'stdio' ? 'Agent VM' : item.auth === 'oauth' ? 'OAuth' : item.auth === 'bearer' ? 'Token' : 'No sign-in' }}</span>
                </p>
                <template v-if="section.key === 'attention'">
                  <p
                    class="mt-1.5 flex items-start gap-1.5 text-xs leading-snug"
                    :class="healthTones[connectionHealth(item)]"
                    role="status"
                  >
                    <Icon :name="connectionHealth(item) === 'error' ? TriangleAlert : connectionHealth(item) === 'sign-in' ? LogIn : connectionHealth(item) === 'credentials' ? KeyRound : RefreshCw" :size="13" class="mt-0.5 shrink-0" />{{ reason(item) }}
                  </p>
                  <p v-if="connectionFix(item) !== 'oauth-settings' && item.auth === 'oauth' && !item.clientId && item.state !== 'connected'" class="relative z-1 mt-1 flex items-center gap-1 text-2xs leading-snug text-muted">
                    <button type="button" class="font-semibold text-accent hover:underline phone:-my-3.5 phone:py-3.5" @click="router.push({ path: `/mcps/${item.id}`, query: { section: 'sign-in', oauthSettings: '1' } })">
                      OAuth settings
                    </button>
                    <UiHelp :about="`OAuth settings of ${item.name}`" text="If the provider stops sign-in, return here and enter its registered client ID in OAuth settings." />
                  </p>
                </template>
                <p v-else class="mt-1.5 hidden flex-wrap items-center gap-x-2.5 gap-y-1 text-2xs text-muted @max-[820px]:flex">
                  <span class="inline-flex items-center gap-1.5 font-semibold" :class="healthTones[connectionHealth(item)]"><span class="size-1.5 rounded-full bg-current" />{{ healthLabels[connectionHealth(item)] }}</span>
                  <span v-if="item.enabled">{{ enabledToolCount(item) }}/{{ item.tools.length }} tools</span>
                  <span v-if="agentsOf(item).length">{{ agentsOf(item).length }} {{ agentsOf(item).length === 1 ? 'agent' : 'agents' }}</span>
                  <span v-if="item.checkedAt">{{ checkedLabel(item.checkedAt) }}</span>
                </p>
                <div v-if="section.key === 'attention'" class="relative z-1 mt-2.5 hidden gap-2 @max-[820px]:flex">
                  <UiButton
                    v-if="connectionFix(item) === 'sign-in'"
                    size="small"
                    variant="primary"
                    :disabled="!!busy[item.id]"
                    @click="run(item, 'connect', $event)"
                  >
                    <Icon :name="busy[item.id] === 'connect' ? LoaderCircle : LogIn" :size="14" :class="{ 'animate-spin motion-reduce:animate-none': busy[item.id] === 'connect' }" />Sign in
                  </UiButton>
                  <UiButton
                    v-else-if="connectionFix(item)"
                    size="small"
                    variant="primary"
                    @click="openFixSettings(item)"
                  >
                    <Icon :name="KeyRound" :size="14" />{{ fixLabel(connectionFix(item)) }}
                  </UiButton>
                  <UiButton size="small" :disabled="!!busy[item.id]" @click="run(item, 'test', $event)">
                    <Icon
                      v-if="busy[item.id] === 'test'"
                      :name="LoaderCircle"
                      :size="14"
                      class="animate-spin motion-reduce:animate-none"
                    />{{ connectionHealth(item) === 'untested' ? 'Test' : 'Retry' }}
                  </UiButton>
                </div>
              </div>
            </div>

            <div v-if="section.key === 'attention'" class="relative z-1 flex gap-2 @max-[820px]:hidden">
              <UiButton size="small" :disabled="!!busy[item.id]" @click="run(item, 'test', $event)">
                <Icon
                  v-if="busy[item.id] === 'test'"
                  :name="LoaderCircle"
                  :size="14"
                  class="animate-spin motion-reduce:animate-none"
                />{{ connectionHealth(item) === 'untested' ? 'Test' : 'Retry' }}
              </UiButton>
              <UiButton
                v-if="connectionFix(item) === 'sign-in'"
                size="small"
                variant="primary"
                :disabled="!!busy[item.id]"
                @click="run(item, 'connect', $event)"
              >
                <Icon :name="busy[item.id] === 'connect' ? LoaderCircle : LogIn" :size="14" :class="{ 'animate-spin motion-reduce:animate-none': busy[item.id] === 'connect' }" />Sign in to {{ item.name }}
              </UiButton>
              <UiButton
                v-else-if="connectionFix(item)"
                size="small"
                variant="primary"
                @click="openFixSettings(item)"
              >
                <Icon :name="KeyRound" :size="14" />{{ fixLabel(connectionFix(item)) }}
              </UiButton>
            </div>
            <template v-else>
              <div class="text-xs text-muted @max-[820px]:hidden">
                <template v-if="item.enabled">
                  <strong class="text-[13px] text-ink">{{ item.enabledTools === null ? `All ${item.tools.length}` : enabledToolCount(item) }}</strong>
                  {{ item.enabledTools === null ? '· new ones too' : `of ${item.tools.length}` }}
                  <span class="mt-1.5 block h-1 w-27 overflow-hidden rounded-full bg-hover"><span class="block h-full rounded-full bg-accent" :style="{ width: `${item.tools.length ? (enabledToolCount(item) / item.tools.length) * 100 : 0}%` }" /></span>
                </template>
                <template v-else>
                  {{ item.tools.length }} tools
                </template>
              </div>
              <div class="flex min-w-0 items-center text-xs text-muted @max-[820px]:hidden">
                <template v-if="agentsOf(item).length">
                  <span class="flex shrink-0">
                    <AgentAvatar
                      v-for="entry in agentsOf(item).slice(0, 3)"
                      :key="entry.agent.id"
                      :name="entry.agent.name"
                      :identity="entry.agent.id"
                      :size="22"
                      class="-ml-1.5 rounded-[7px] ring-2 ring-surface first:ml-0"
                    />
                  </span>
                  <span class="ml-2 truncate">{{ agentsOf(item).length }} {{ agentsOf(item).length === 1 ? 'agent' : 'agents' }}</span>
                </template>
                <span v-else>{{ !item.enabled ? 'Hidden from agents' : listKnown('agents') ? 'No agent yet' : 'Not known yet' }}</span>
              </div>
              <div class="text-xs @max-[820px]:hidden">
                <span class="flex items-center gap-1.5 font-semibold" :class="healthTones[connectionHealth(item)]"><span class="size-1.5 rounded-full bg-current" />{{ healthLabels[connectionHealth(item)] }}</span>
                <span v-if="item.checkedAt" class="mt-0.5 block pl-3 text-2xs text-muted">{{ checkedLabel(item.checkedAt) }}</span>
              </div>
            </template>
            <span class="text-subtle @max-[820px]:self-center"><Icon :name="ChevronRight" :size="17" /></span>
          </article>
        </div>
      </section>
    </div>
    <Empty v-else title="No matching connections" />
  </template>
  <Empty v-else-if="listKnown('mcps')" title="Connect your tools">
    <p>
      Paste a server URL, a command or an mcpServers configuration. Then choose which agents can use it.
    </p>
    <UiButton variant="primary" @click="add">
      <Icon :name="Plus" :size="16" />Add your first MCP
    </UiButton>
  </Empty>

  <McpAddDialog v-if="adding" :return-focus="focusAfterAdd" @close="adding = false" />
</template>
