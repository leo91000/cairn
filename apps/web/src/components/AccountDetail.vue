<script setup lang="ts">
import type { Account } from '../../../../packages/contracts/accounts'
import type { Chat } from '../../../../packages/contracts/chats'
import type { AccountsState } from '../accounts'
import type { DialogReturnFocus } from '../navigation-focus'
import {
  computed,
  nextTick,
  ref,
  watch,
} from 'vue'
import { generalWindows, providers, remainingPercent } from '../../../../packages/contracts/accounts'
import { reconnectLabel, resetLabel } from '../accounts'
import { api } from '../api'
import { engineFor } from '../engine-cards'
import {
  Minus,
  Plus,
  RefreshCw,
  RotateCcw,
  Trash2,
} from '../icons'
import { focusAfterAsyncAction } from '../navigation-focus'
import AccountBadge from './AccountBadge.vue'
import AgentAvatar from './AgentAvatar.vue'
import Icon from './Icon.vue'
import Modal from './Modal.vue'
import ProviderMark from './ProviderMark.vue'
import UiAlert from './UiAlert.vue'
import UiButton from './UiButton.vue'
import UiHelp from './UiHelp.vue'
import UiSwitch from './UiSwitch.vue'
import UsageBar from './UsageBar.vue'
import UsageRing from './UsageRing.vue'

// Everything about one account: its usage windows, what runs on it and its settings.
const props = defineProps<{ account: Account, accounts: AccountsState, returnFocus?: DialogReturnFocus }>()
const emit = defineEmits<{ close: [], reconnect: [] }>()
const name = ref(props.account.name)
const removing = ref(false)
const activeChats = ref<Chat[]>([])
const quota = computed(() => props.account.antigravityQuota)
const quotaPrerequisite = computed(() => {
  if (props.account.state === 'error')
    return 'Reconnect this Google account to check its quota.'
  if (!props.account.enabled)
    return 'Turn on Use for new runs to check this account’s quota.'
  return ''
})
const quotaNotice = computed(() => {
  const messages: string[] = []
  if (quota.value?.error)
    messages.push('Antigravity quota is unavailable.')
  if (quota.value?.stale && quota.value.windows.length)
    messages.push('These values are out of date.')
  if (messages.length)
    messages.push(quotaPrerequisite.value || 'Use Check usage now in Connections to check again.')
  return messages.join(' ')
})
const general = computed(() => generalWindows(props.account.usage))
const others = computed(() => (props.account.usage?.windows ?? []).filter(window => window.models.length))
const paused = computed(() => props.account.status === 'paused')
const busy = computed(() => props.accounts.busy.value)
const running = computed(() => props.account.activeChatIds)
const engine = computed(() => props.account.provider === 'acp' ? engineFor(props.account.modelProvider) : undefined)
const provider = computed(() => providers[props.account.provider])
watch(() => props.account.name, value => (name.value = value))
watch(() => running.value.join(), async () => {
  if (!running.value.length) {
    activeChats.value = []
    return
  }

  const chats = await api<Chat[]>('/chats').catch(() => [])
  activeChats.value = chats.filter(chat => running.value.includes(chat.id))
}, { immediate: true })

async function changeRuns(offset: number, event: MouseEvent) {
  const button = event.currentTarget as HTMLButtonElement
  await props.accounts.update(props.account.id, { maxConcurrentRuns: props.account.maxConcurrentRuns + offset })
  await nextTick()
  // At one run the button just used stays disabled: the other one goes on.
  if (button.disabled)
    focusAfterAsyncAction(document, button, button.parentElement?.querySelector<HTMLElement>('button:enabled') ?? undefined)
}

function renameWithEnter(event: KeyboardEvent) {
  // This Enter confirms the word being composed.
  if (event.isComposing)
    return
  event.preventDefault()
  void rename()
}

function askRemoval() {
  props.accounts.clearError()
  removing.value = true
}

function cancelRemoval() {
  props.accounts.clearError()
  removing.value = false
}

async function rename() {
  // Saving disables the field, whose change was already sent with Enter.
  if (busy.value)
    return
  if (name.value.trim() && name.value.trim() !== props.account.name)
    await props.accounts.update(props.account.id, { name: name.value.trim() })
}

async function remove() {
  if (await props.accounts.remove(props.account.id)) {
    removing.value = false
    emit('close')
  }
}

const note = computed(() => {
  const { usage, state } = props.account
  if (state === 'pending')
    return 'Finish signing in to see this account’s usage.'
  if (props.account.provider === 'acp')
    return 'Check usage with the provider of this ACP instance.'
  if (props.account.provider === 'antigravity') {
    if (props.account.modelProvider === 'google')
      return quotaNotice.value || quotaPrerequisite.value || 'Use Check usage now in Connections to check this Google account’s quota.'
    return 'Usage is available in the Google dashboard for your project.'
  }

  if (usage?.error)
    return usage.error
  return props.account.status === 'unavailable' ? 'Usage appears after the first check, within a minute.' : `${provider.value.label} has not reported usage yet. Runs can still use this account.`
})
</script>

<template>
  <Modal
    :title="account.name"
    drawer
    :return-focus="returnFocus"
    @close="emit('close')"
  >
    <template #heading>
      <span class="flex min-w-0 items-center gap-3.5">
        <AgentAvatar
          :name="account.name"
          :identity="account.id"
          :size="44"
          :working="running.length > 0"
        />
        <span class="min-w-0">
          <span class="block truncate font-heading text-[19px] leading-tight font-extrabold tracking-[-0.02em]">{{ account.name }}</span>
          <span class="mt-0.5 flex min-w-0 items-center gap-1.5 text-xs font-normal text-muted">
            <ProviderMark :provider="account.provider" :engine="engine" :size="15" />
            <span class="truncate">{{ engine?.label ?? provider.label }}<template v-if="account.provider !== 'acp' && (account.modelProviderName || account.email)"> · {{ account.modelProviderName || account.email }}</template><template v-if="account.plan"> · {{ account.plan }}</template></span>
          </span>
          <span v-if="account.status !== 'ready'" class="mt-2 flex"><AccountBadge :account="account" /></span>
        </span>
      </span>
    </template>
    <div class="flex flex-1 flex-col">
      <div v-if="account.state === 'error' || (accounts.error.value && !removing)" class="px-6.5 pt-3 phone:px-5">
        <UiAlert>{{ (!removing && accounts.error.value) || account.error || 'Reconnect this account to keep using it.' }}</UiAlert>
      </div>

      <section v-if="account.provider === 'acp'" class="border-b border-line px-6.5 py-5 phone:px-5">
        <details :key="account.id" class="text-sm wrap-anywhere">
          <summary class="cursor-pointer font-semibold">
            Technical details
          </summary>
          {{ account.modelProviderName || account.modelProvider }}
        </details>
        <p class="mt-2 text-xs text-muted">
          To change the engine or version, add another instance and select it in the agent’s model settings. Existing conversations stay on this instance.
        </p>
      </section>
      <section class="border-b border-line px-6.5 py-5 phone:px-5" aria-labelledby="account-usage">
        <h3 id="account-usage" class="mb-3.5 text-sm! font-bold!">
          Usage left
        </h3>
        <template v-if="quota?.windows.length">
          <div class="grid gap-3">
            <div v-for="window in quota.windows" :key="window.id" class="grid gap-1.5">
              <div class="flex justify-between gap-3 text-xs">
                <span>{{ window.label }}</span><b class="tabular-nums">{{ Math.round(window.remainingPercent) }}%</b>
              </div>
              <UsageBar :remaining="window.remainingPercent" :muted="paused || quota.stale" :label="`${account.name} ${window.label} remaining`" />
              <p v-if="window.resetsAt" class="text-xs text-muted">
                {{ resetLabel(window.resetsAt) }}
              </p>
            </div>
          </div>
          <p v-if="quotaNotice" class="mt-3 text-xs text-muted" role="status">
            {{ quotaNotice }}
          </p>
        </template>
        <div v-else-if="general.length" class="flex items-center gap-5">
          <UsageRing :windows="general" :remaining="account.remainingPercent" :muted="paused || account.stale" />
          <dl class="grid min-w-0 flex-1 gap-2.5 text-xs">
            <div v-for="(window, index) in general" :key="window.id" class="grid grid-cols-[10px_minmax(0,1fr)] gap-x-2">
              <span class="mt-[5px] size-2 rounded-full" :class="index === 0 ? 'bg-accent' : 'bg-accent/50'" />
              <dt class="font-semibold">
                {{ window.label }} · <span class="tabular-nums">{{ Math.round(remainingPercent(window)) }}%</span>
              </dt>
              <dd v-if="window.resetsAt" class="col-start-2 text-muted">
                {{ resetLabel(window.resetsAt) }}
              </dd>
            </div>
            <div v-if="account.usage?.resets?.available" class="grid grid-cols-[10px_minmax(0,1fr)] gap-x-2">
              <Icon :name="RotateCcw" :size="11" class="mt-[3px] text-muted" />
              <dt class="font-semibold">
                {{ account.usage.resets.available }} banked {{ account.usage.resets.available === 1 ? 'reset' : 'resets' }}
              </dt>
              <dd class="col-start-2 text-muted">
                Used automatically at 2% left
              </dd>
            </div>
          </dl>
        </div>
        <p v-else class="text-sm text-muted">
          {{ note }}
        </p>
        <div v-if="others.length" class="mt-4 grid gap-3">
          <div v-for="window in others" :key="window.id" class="grid gap-1.5">
            <div class="flex justify-between gap-3 text-xs">
              <span>{{ window.label }}</span><b class="tabular-nums">{{ Math.round(remainingPercent(window)) }}%</b>
            </div>
            <UsageBar :remaining="remainingPercent(window)" :muted="paused || account.stale" :label="`${account.name} ${window.label} remaining`" />
          </div>
        </div>
        <p v-if="account.resetError" class="mt-3 text-xs text-warning" role="status">
          {{ account.resetError }}
        </p>
        <p v-else-if="general.length && account.stale" class="mt-3 text-xs text-muted" role="status">
          {{ account.usage?.error || 'These values are out of date. Usage is checked again automatically.' }}
        </p>
        <p v-if="account.usage?.useBalance" class="mt-3 text-xs text-muted">
          Use balance is enabled in OpenCode. Requests can use paid Zen credits after Go limits are reached.
        </p>
      </section>

      <section class="border-b border-line px-6.5 py-5 phone:px-5" aria-labelledby="account-runs">
        <h3 id="account-runs" class="mb-2 text-sm! font-bold!">
          Running now · {{ running.length }} of {{ account.maxConcurrentRuns }}
        </h3>
        <p v-if="!running.length" class="text-sm text-muted">
          Nothing is running on this account.
        </p>
        <RouterLink
          v-for="id in running"
          :key="id"
          :to="`/chats/${activeChats.find(chat => chat.id === id)?.slug || id}`"
          class="mt-2 flex items-center gap-2.5 rounded-xl bg-inset px-3 py-2.5 text-sm text-ink hover:bg-hover"
          @click="emit('close')"
        >
          <AgentAvatar :name="activeChats.find(chat => chat.id === id)?.agentName || 'Agent'" :size="24" working />
          <span class="min-w-0 flex-1 truncate">{{ activeChats.find(chat => chat.id === id)?.title || 'Conversation' }}</span>
          <span class="shrink-0 text-2xs text-muted">{{ activeChats.find(chat => chat.id === id)?.agentName }}</span>
        </RouterLink>
      </section>

      <section class="grid gap-4 px-6.5 py-5 phone:px-5" aria-label="Account settings">
        <label class="gap-1.5 text-sm text-ink">
          Name
          <input
            v-model="name"
            maxlength="100"
            autocomplete="off"
            :disabled="busy"
            @change="rename"
            @keydown.enter="renameWithEnter"
          >
        </label>
        <div class="flex items-center justify-between gap-4 text-sm">
          <span class="flex items-center gap-1">Parallel runs<UiHelp about="Parallel runs" text="Lowering it lets current runs finish." /></span>
          <span class="inline-flex h-9 items-center rounded-full border border-line phone:h-11.5">
            <button
              type="button"
              class="grid size-9 phone:size-11 place-items-center rounded-full text-muted hover:text-ink disabled:opacity-40"
              aria-label="Fewer parallel runs"
              :disabled="busy || account.maxConcurrentRuns <= 1"
              @click="changeRuns(-1, $event)"
            >
              <Icon :name="Minus" :size="14" />
            </button>
            <b class="min-w-7 text-center font-heading tabular-nums" aria-live="polite">{{ account.maxConcurrentRuns }}</b>
            <button
              type="button"
              class="grid size-9 phone:size-11 place-items-center rounded-full text-muted hover:text-ink disabled:opacity-40"
              aria-label="More parallel runs"
              :disabled="busy"
              @click="changeRuns(1, $event)"
            >
              <Icon :name="Plus" :size="14" />
            </button>
          </span>
        </div>
        <div class="flex items-center justify-between gap-4 text-sm">
          <div class="flex min-w-0 flex-1 items-center gap-1">
            <label for="account-new-runs" class="block! cursor-pointer text-sm! font-normal! text-ink!">Use for new runs</label>
            <UiHelp about="Use for new runs" text="Turn off to pause this account." />
          </div>
          <UiSwitch
            input-id="account-new-runs"
            :model-value="account.enabled"
            label="Use for new runs"
            :disabled="busy || account.state === 'pending'"
            @update:model-value="accounts.update(account.id, { enabled: $event })"
          />
        </div>
      </section>

      <footer class="mt-auto flex flex-wrap items-center gap-2 border-t border-line px-6.5 py-4 phone:px-5">
        <UiButton size="small" :disabled="busy || running.length > 0" @click="emit('reconnect')">
          <Icon :name="RefreshCw" :size="14" />{{ reconnectLabel(account) }}
        </UiButton>
        <UiButton
          size="small"
          class="ml-auto border-transparent text-danger"
          :disabled="busy || running.length > 0"
          @click="askRemoval"
        >
          <Icon :name="Trash2" :size="14" />Remove
        </UiButton>
      </footer>
    </div>
  </Modal>
  <Modal
    v-if="removing"
    :title="`Remove ${account.name}?`"
    :return-focus="returnFocus"
    @close="cancelRemoval"
  >
    <div class="grid gap-4 p-6">
      <p v-if="account.provider === 'acp'">
        This deletes the saved credentials. Conversations pinned to this instance can no longer run. To stop new runs temporarily, pause the account instead.
      </p>
      <p v-else>
        Its saved credentials are deleted from this server. Runs that use {{ provider.label }} will use your other accounts.
      </p>
      <UiAlert v-if="accounts.error.value">
        {{ accounts.error.value }}
      </UiAlert>
    </div>
    <footer class="flex justify-end gap-3 border-t border-line p-4">
      <UiButton @click="cancelRemoval">
        Cancel
      </UiButton>
      <UiButton variant="danger" :disabled="busy" @click="remove">
        Remove account
      </UiButton>
    </footer>
  </Modal>
</template>
