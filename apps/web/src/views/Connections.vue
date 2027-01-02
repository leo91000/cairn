<script setup lang="ts">
import type { RouteLocationRaw } from 'vue-router'
import type { Account, Provider } from '../../../../packages/contracts/accounts'
import type { McpView } from '../../../../packages/contracts/mcp'
import type { PluginEntry } from '../plugins'
import {
  computed,
  nextTick,
  onMounted,
  ref,
  watch,
} from 'vue'
import { useRouter } from 'vue-router'
import { providers } from '../../../../packages/contracts/accounts'
import { connectsWithKey, useAccounts } from '../accounts'
import {
  checkResourceList,
  listKnown,
  listStatus,
  refreshAgentList,
  state,
} from '../api'
import { chatList } from '../chat-list'
import AccountDetail from '../components/AccountDetail.vue'
import AccountRow from '../components/AccountRow.vue'
import AccountSignIn from '../components/AccountSignIn.vue'
import Icon from '../components/Icon.vue'
import McpAddDialog from '../components/McpAddDialog.vue'
import McpMark from '../components/McpMark.vue'
import MenuButton from '../components/MenuButton.vue'
import PluginMark from '../components/PluginMark.vue'
import ProviderMark from '../components/ProviderMark.vue'
import ResourceListStatus from '../components/ResourceListStatus.vue'
import ToolCard from '../components/ToolCard.vue'
import UiAlert from '../components/UiAlert.vue'
import UiButton from '../components/UiButton.vue'
import UiHelp from '../components/UiHelp.vue'
import {
  ArrowDown,
  ArrowUp,
  Plug,
  Plus,
  Puzzle,
  RefreshCw,
  Server,
} from '../icons'
import {
  agentsWithAccess,
  connectionFix,
  connectionHealth,
  fixLabel,
} from '../mcp-tools'
import { focusAfterAsyncAction, useRecoveredFocus, useSteadyFocus } from '../navigation-focus'
import { connectionState } from '../plugins'
import {
  accountNeedsOwner,
  awaitedProviders,
  pluginNeedsOwner,
  shareSpaceRead,
  usePluginCatalog,
} from '../space-status'
import { buttonBase, buttonSizes, buttonVariants } from '../ui'

// The accounts coding agents run on, then the plugins and MCP servers they can use.
const router = useRouter()
const accounts = useAccounts()
const shareAccounts = shareSpaceRead('accounts')
watch([accounts.accounts, accounts.signIn, accounts.required, accounts.loaded, accounts.readError], () => {
  shareAccounts(accounts.loaded.value && !accounts.readError.value
    ? { accounts: accounts.accounts.value, signIn: accounts.signIn.value, required: accounts.required.value }
    : undefined)
})
const plugins = usePluginCatalog()
const pluginsFailure = ref<HTMLElement>()
useRecoveredFocus(pluginsFailure, () => !!plugins.error.value)
onMounted(() => {
  // Who uses each server, and how it is doing, can have changed elsewhere.
  checkResourceList('mcps')
  void refreshAgentList().catch(() => {})
})
const opened = ref<string>()
const adding = ref<Provider | 'any'>()
const replacing = ref<Account>()
const detail = computed<Account | undefined>(() => accounts.accounts.value.find(a => a.id === opened.value))
// Coding agents whose runs wait: none of their accounts can be used, or they have none.
const awaited = computed(() => awaitedProviders({ accounts: accounts.accounts.value, signIn: null, required: accounts.required.value }, state.agents, chatList.value))
// What needs its owner comes first. Accounts tried in an order keep it.
const groups = computed(() => (Object.keys(providers) as Provider[]).map((provider) => {
  const items = accounts.accounts.value.filter(a => a.provider === provider)
  if (providers[provider].ordered)
    items.sort((a, b) => (a.priority ?? Number.MAX_SAFE_INTEGER) - (b.priority ?? Number.MAX_SAFE_INTEGER) || (a.createdAt ?? 0) - (b.createdAt ?? 0))
  else
    items.sort((a, b) => Number(accountNeedsOwner(b)) - Number(accountNeedsOwner(a)))
  return { provider, items, waits: awaited.value.includes(provider) || items.some(accountNeedsOwner) }
}).filter(group => group.items.length).sort((a, b) => Number(b.waits) - Number(a.waits)))
const missing = computed(() => awaited.value.filter(provider => !groups.value.some(group => group.provider === provider)))
// A sign-in that is still pending or failed reopens its window, including after a reload.
// Started elsewhere, it waits until the form in use here is closed: closing its window would cancel it.
const addingMcp = ref(false)
const signingIn = computed(() => adding.value !== undefined || (!detail.value && !addingMcp.value && ['pending', 'failed'].includes(accounts.signIn.value?.state ?? '')))

// The card of a coding agent without account leaves the page once its sign-in starts.
// Each window starts and ends without the refusal of the previous one.
watch([opened, adding, signingIn], () => accounts.clearError())
const heading = ref<HTMLElement>()
let card: HTMLElement | undefined

/** What lets the runs of a coding agent start again. */
function remedy(items: Account[]) {
  const failing = items.filter(accountNeedsOwner)
  if (!failing.length)
    return 'resume an account'
  return failing.every(account => connectsWithKey(account.provider, account.modelProvider)) ? 'replace a key or credentials' : 'sign in'
}

async function reconnect(account: Account) {
  card = undefined
  opened.value = undefined
  // A key or credentials are replaced; a sign-in account signs in again.
  if (connectsWithKey(account.provider, account.modelProvider)) {
    replacing.value = account
    adding.value = account.provider
  }
  else {
    await accounts.reconnect(account.id)
  }
}

// Auto tries ordered connections top to bottom.
async function move(items: Account[], index: number, offset: number, event: MouseEvent) {
  const arrow = event.currentTarget as HTMLButtonElement
  const ids = items.map(a => a.id)
  const [id] = ids.splice(index, 1)
  ids.splice(index + offset, 0, id)
  await accounts.reorder(items[0].provider, ids)
  await nextTick()
  // At either end of the list the arrow just used stays disabled: the other one goes on.
  if (arrow.disabled)
    focusAfterAsyncAction(document, arrow, arrow.parentElement?.querySelector<HTMLElement>('button:enabled') ?? undefined)
}

function addAccount() {
  card = undefined
  adding.value = 'any'
}

function connect(provider: Provider, event: MouseEvent) {
  adding.value = provider
  card = event.currentTarget as HTMLElement
}

function focusAfterSignIn() {
  return card && !card.isConnected ? heading.value : undefined
}

// A removed account takes its row along.
function focusAfterDetail() {
  return opened.value && !detail.value ? heading.value : undefined
}

function closeSignIn() {
  adding.value = undefined
  replacing.value = undefined
}

interface Tool {
  key: string
  to: RouteLocationRaw
  name: string
  detail: string
  problem?: string
  action?: string
  tone?: 'danger' | 'warning'
  muted?: boolean
  plugin?: PluginEntry
  mcp?: McpView
}

const agentCount = (count: number) => count ? `${count} ${count === 1 ? 'agent' : 'agents'}` : 'No agent yet'

function pluginTool(entry: PluginEntry): Tool {
  const connections = plugins.catalog.value.connections.filter(connection => connection.pluginId === entry.id)
  const requests = connections.reduce((count, connection) => count + connection.requests.length, 0)
  const failed = connections.map(connectionState).find(status => status.tone === 'coral')
  // The catalog omits grants for selected tools.
  const agents = new Set(connections.flatMap(connection => connection.agentIds ?? [])).size
  const fullAccess = agents ? `Full access for ${agentCount(agents)}` : 'No full access grants'
  const review = entry.status === 'needs_approval' || entry.status === 'invalid'
  let issue: Pick<Tool, 'problem' | 'action' | 'tone'> = {}
  // Files that changed stop the connections too: approving them comes first.
  if (entry.status === 'invalid')
    issue = { problem: 'Invalid package', action: 'Open', tone: 'danger' }
  else if (entry.status === 'needs_approval')
    issue = { problem: 'Needs approval', action: 'Review', tone: 'warning' }
  else if (failed)
    issue = { problem: failed.label, action: 'Open', tone: 'danger' }
  else if (requests)
    issue = { problem: `${requests} access ${requests === 1 ? 'request' : 'requests'}`, action: 'Review', tone: 'warning' }
  else if (entry.status === 'update')
    issue = { problem: 'Update to review', action: 'Review', tone: 'warning' }

  const paused = connections.length > 0 && connections.every(connection => !connection.enabled)
  return {
    key: `plugin:${entry.id}`,
    // A package not approved yet has no page of its own: its review opens from the plugins.
    to: review ? '/plugins' : `/plugins/${entry.id}`,
    name: entry.manifest?.name ?? entry.id,
    detail: paused ? 'Plugin · Paused' : entry.manifest?.agentAccess ? `Plugin · ${fullAccess}` : 'Plugin',
    ...issue,
    muted: paused,
    plugin: entry,
  }
}

const healthProblems = {
  'error': 'Connection failed',
  'sign-in': 'Sign-in needed',
  'credentials': 'Credentials needed',
  'untested': 'Not tested yet',
} as const

function mcpTool(mcp: McpView): Tool {
  const health = connectionHealth(mcp)
  return {
    key: `mcp:${mcp.id}`,
    to: `/mcps/${mcp.id}`,
    name: mcp.name,
    detail: health === 'off' ? 'MCP · Off' : listKnown('agents') ? `MCP · ${agentCount(agentsWithAccess(state.agents, mcp).length)}` : 'MCP',
    problem: health === 'connected' || health === 'off' ? undefined : healthProblems[health],
    action: fixLabel(connectionFix(mcp)) || 'Open',
    tone: health === 'error' ? 'danger' : 'warning',
    muted: health === 'off',
    mcp,
  }
}

// What needs its owner comes first; a plugin nobody set up stays with the plugins.
const tools = computed<Tool[]>(() => {
  const { packages, connections } = plugins.catalog.value
  return [
    ...packages.filter(entry => pluginNeedsOwner(entry, connections) || connections.some(connection => connection.pluginId === entry.id)).map(pluginTool),
    ...state.mcps.map(mcpTool),
  ].sort((a, b) => Number(!!b.problem) - Number(!!a.problem) || Number(!!a.muted) - Number(!!b.muted))
})
const toolsRead = computed(() => plugins.loaded.value && listKnown('mcps'))
const accountList = ref<HTMLElement>()
const toolList = ref<HTMLElement>()
const toolsHeading = ref<HTMLElement>()
useSteadyFocus((held) => {
  if (accountList.value?.contains(held))
    return () => heading.value
  return toolList.value?.contains(held) ? () => toolsHeading.value : undefined
})
const primaryButton = [buttonBase, buttonVariants.primary, buttonSizes.default].join(' ')
</script>

<template>
  <div class="page-heading mb-7 flex flex-wrap items-end justify-between gap-4 phone:mb-5 phone:items-center">
    <div>
      <div class="flex items-center gap-1">
        <h1>Connections</h1>
        <UiHelp about="Connections" text="The accounts your agents run on, and the tools they can use." />
      </div>
    </div>
    <MenuButton label="Connect something" :trigger-class="primaryButton" :width="250">
      <template #trigger>
        <Icon :name="Plus" :size="16" /><span>Connect<span class="phone:hidden"> something</span></span>
      </template>
      <template #default="{ select }">
        <button
          type="button"
          role="menuitem"
          tabindex="-1"
          class="menu-item"
          :disabled="accounts.busy.value"
          @click="select(addAccount)"
        >
          <Icon :name="Plug" :size="16" />An account for your agents
        </button>
        <button
          type="button"
          role="menuitem"
          tabindex="-1"
          class="menu-item"
          @click="select(() => router.push('/plugins'))"
        >
          <Icon :name="Puzzle" :size="16" />A plugin
        </button>
        <button
          type="button"
          role="menuitem"
          tabindex="-1"
          class="menu-item"
          @click="select(() => addingMcp = true)"
        >
          <Icon :name="Server" :size="16" />An MCP server
        </button>
      </template>
    </MenuButton>
  </div>
  <UiAlert v-if="accounts.error.value && !signingIn && !detail" class="mb-4">
    {{ accounts.error.value }}
  </UiAlert>

  <section aria-labelledby="accounts-title">
    <div class="mb-3 flex flex-wrap items-center justify-between gap-x-4 gap-y-2">
      <h2
        id="accounts-title"
        ref="heading"
        tabindex="-1"
        class="text-base! font-bold! outline-none"
      >
        Accounts
      </h2>
      <span class="flex items-center gap-2 text-[13px] text-muted">
        <button
          type="button"
          class="grid size-8 place-items-center rounded-full text-subtle hover:bg-hover hover:text-ink focus-visible:outline-2 focus-visible:outline-accent disabled:opacity-50 phone:size-11"
          aria-label="Check usage now"
          title="Check usage now"
          :disabled="accounts.busy.value"
          @click="accounts.refresh()"
        >
          <Icon :name="RefreshCw" :size="15" :class="{ 'animate-spin motion-reduce:animate-none': accounts.busy.value }" />
        </button>
        <UiButton size="small" :disabled="accounts.busy.value" @click="addAccount">
          <Icon :name="Plus" :size="14" />Add account
        </UiButton>
      </span>
    </div>
    <p v-if="!accounts.loaded.value && !accounts.readError.value" class="py-6 text-muted" role="status">
      Loading accounts…
    </p>
    <div v-else-if="accounts.loaded.value" ref="accountList">
      <section
        v-for="provider in missing"
        :key="provider"
        class="mb-3 flex flex-wrap items-center gap-3.5 rounded-[18px] border border-danger/50 bg-surface px-5 py-4 phone:px-4"
        :aria-label="`${providers[provider].label} accounts`"
      >
        <ProviderMark :provider="provider" />
        <p class="min-w-0 flex-1 basis-52 text-[13.5px]">
          <strong class="font-semibold">No {{ providers[provider].label }} account yet.</strong> {{ providers[provider].label }} runs wait until you add one.
        </p>
        <UiButton
          size="small"
          variant="primary"
          :disabled="accounts.busy.value"
          @click="connect(provider, $event)"
        >
          <Icon :name="Plus" :size="14" />Add {{ providers[provider].label }} account
        </UiButton>
      </section>
      <div v-if="groups.length" class="accounts divide-y divide-line overflow-hidden rounded-[20px] border border-line bg-surface">
        <section
          v-for="group in groups"
          :key="group.provider"
          class="account-group divide-y divide-line"
          :aria-label="`${providers[group.provider].label} accounts`"
        >
          <p v-if="awaited.includes(group.provider)" class="px-5 py-2.5 text-[13px] font-semibold text-danger phone:px-4">
            {{ providers[group.provider].label }} runs wait until you {{ remedy(group.items) }}.
          </p>
          <div v-if="providers[group.provider].ordered && group.items.length > 1" class="flex items-center gap-1 px-5 py-2.5 text-[13px] text-muted phone:px-4">
            <p>Order of {{ providers[group.provider].label }} connections</p>
            <UiHelp
              :about="`Order of ${providers[group.provider].label} connections`"
              :text="`${providers[group.provider].label} models offered by several connections run on the first available one, top to bottom.`"
            />
          </div>
          <p v-else-if="group.provider === 'acp'" class="px-5 py-2.5 text-[13px] text-muted phone:px-4">
            Each ACP instance has its own credentials and models. Sign in to Grok Build here with your Grok account. Runs stay on the selected instance.
          </p>
          <p v-else-if="group.items.length > 1" class="px-5 py-2.5 text-[13px] text-muted phone:px-4">
            New {{ providers[group.provider].label }} runs prefer the available account with the most capacity left.
          </p>
          <div
            v-for="(account, index) in group.items"
            :key="account.id"
            class="flex items-stretch"
          >
            <div class="@container min-w-0 flex-1">
              <AccountRow
                :account="account"
                :selected="account.id === opened"
                @open="opened = account.id"
              />
            </div>
            <div v-if="providers[group.provider].ordered && group.items.length > 1" class="flex shrink-0 flex-col justify-center gap-0.5 pr-3">
              <button
                type="button"
                class="grid size-7 place-items-center rounded-full text-subtle hover:bg-hover hover:text-ink disabled:opacity-30 phone:size-11"
                :aria-label="`Move ${account.name} up`"
                :disabled="accounts.busy.value || index === 0"
                @click="move(group.items, index, -1, $event)"
              >
                <Icon :name="ArrowUp" :size="14" />
              </button>
              <button
                type="button"
                class="grid size-7 place-items-center rounded-full text-subtle hover:bg-hover hover:text-ink disabled:opacity-30 phone:size-11"
                :aria-label="`Move ${account.name} down`"
                :disabled="accounts.busy.value || index === group.items.length - 1"
                @click="move(group.items, index, 1, $event)"
              >
                <Icon :name="ArrowDown" :size="14" />
              </button>
            </div>
          </div>
        </section>
      </div>
      <p v-else-if="!missing.length && !accounts.readError.value" class="rounded-[20px] border border-dashed border-control px-5 py-6 text-[13.5px] text-muted">
        No account yet. Connect Claude, Codex, OpenCode, Antigravity or an ACP instance.
      </p>
    </div>
  </section>

  <section class="mt-9" aria-labelledby="tools-title">
    <h2
      id="tools-title"
      ref="toolsHeading"
      tabindex="-1"
      class="mb-3 text-base! font-bold! outline-none"
    >
      Tools
    </h2>
    <UiAlert v-if="plugins.error.value" class="mb-3">
      <div ref="pluginsFailure" class="flex flex-wrap items-center justify-between gap-2">
        <span>The plugins could not be loaded. {{ plugins.error.value }}</span>
        <UiButton size="small" @click="plugins.retry()">
          Try again
        </UiButton>
      </div>
    </UiAlert>
    <ResourceListStatus kind="mcps" errors-only class="mb-3" />
    <ResourceListStatus
      v-if="listStatus.mcps.phase !== 'error'"
      kind="agents"
      errors-only
      class="mb-3"
    />
    <p v-if="!toolsRead && !tools.length && !plugins.error.value && listStatus.mcps.phase !== 'error'" class="py-4 text-muted" role="status">
      Loading tools…
    </p>
    <p v-else-if="toolsRead && !tools.length && !plugins.error.value && listStatus.mcps.phase !== 'error'" class="mb-3 text-[13.5px] text-muted">
      No tool yet. A plugin such as GitHub, or an MCP server, gives your agents new abilities.
    </p>
    <div class="@container">
      <ul ref="toolList" class="grid grid-cols-3 gap-3 @max-[900px]:grid-cols-2 @max-[560px]:grid-cols-1">
        <li v-for="tool in tools" :key="tool.key" class="grid min-w-0 grid-cols-1">
          <ToolCard
            :to="tool.to"
            :name="tool.name"
            :detail="tool.detail"
            :problem="tool.problem"
            :action="tool.action"
            :tone="tool.tone"
            :muted="tool.muted"
          >
            <template #mark>
              <PluginMark
                v-if="tool.plugin"
                :plugin="tool.plugin.id"
                :brand="tool.plugin.manifest?.brand"
                :size="38"
              />
              <McpMark
                v-else
                :name="tool.name"
                :identity="tool.mcp!.id"
                :size="38"
                :muted="tool.muted"
              />
            </template>
          </ToolCard>
        </li>
        <li class="grid min-w-0 grid-cols-1">
          <RouterLink to="/plugins" class="flex min-h-17 items-center gap-3.5 rounded-[18px] border border-dashed border-control px-4 py-3.5 text-sm font-semibold text-muted hover:bg-hover/40 hover:text-ink focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-accent">
            <span class="grid size-9.5 shrink-0 place-items-center rounded-[11px] bg-variant"><Icon :name="Puzzle" :size="18" /></span>See every plugin
          </RouterLink>
        </li>
      </ul>
    </div>
  </section>

  <AccountDetail
    v-if="detail"
    :account="detail"
    :accounts="accounts"
    :return-focus="focusAfterDetail"
    @close="opened = undefined"
    @reconnect="reconnect(detail)"
  />
  <!-- The form that closes leaves a sign-in waiting behind it a window of its own. -->
  <AccountSignIn
    v-if="signingIn"
    :key="adding === undefined ? 'waiting' : 'form'"
    :form="adding !== undefined"
    :accounts="accounts"
    :provider="adding === 'any' ? undefined : adding"
    :account="replacing"
    :return-focus="focusAfterSignIn"
    @close="closeSignIn"
  />
  <McpAddDialog v-if="addingMcp" @close="addingMcp = false" />
</template>
