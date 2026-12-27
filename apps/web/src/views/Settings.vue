<script setup lang="ts">
import type { AuditEntry } from '../../../../packages/contracts/generated/typescript/AuditEntry'
import type { InstallationSettings } from '../../../../packages/contracts/generated/typescript/InstallationSettings'
import {
  computed,
  inject,
  nextTick,
  onBeforeUnmount,
  onMounted,
  ref,
  watch,
  watchEffect,
} from 'vue'
import { useRoute, useRouter } from 'vue-router'
import { providers } from '../../../../packages/contracts/accounts'
import { getInstallationSettings } from '../../../../packages/contracts/generated/getInstallationSettings'
import { listAudit } from '../../../../packages/contracts/generated/listAudit'
import { brands } from '../accounts'
import {
  api,
  beaconEntry,
  notify,
  redirect,
  state,
} from '../api'
import {
  accountKeyboardFocusParam,
  accountSettingsUrl,
  beaconOrigin,
  centralAccount,
  installationHost,
  installationSubdomains,
} from '../beacon-location'
import AccountConfirmation from '../components/AccountConfirmation.vue'
import AppearanceSettings from '../components/AppearanceSettings.vue'
import BuildCacheSettings from '../components/BuildCacheSettings.vue'
import ChatPlanSettings from '../components/ChatPlanSettings.vue'
import ConversationRetentionSettings from '../components/ConversationRetentionSettings.vue'
import Icon from '../components/Icon.vue'
import Modal from '../components/Modal.vue'
import PersonMark from '../components/PersonMark.vue'
import SettingsNav from '../components/SettingsNav.vue'
import SettingsRow from '../components/SettingsRow.vue'
import SettingsSection from '../components/SettingsSection.vue'
import TaskStorageSettings from '../components/TaskStorageSettings.vue'
import UiAlert from '../components/UiAlert.vue'
import UiButton from '../components/UiButton.vue'
import UiHelp from '../components/UiHelp.vue'
import {
  ArrowLeft,
  Copy,
  KeyRound,
  Plus,
} from '../icons'
import { installationKey } from '../installation-context'
import {
  focusAndReveal,
  focusIsUnclaimed,
  focusNavigationDestination,
  restoreUnclaimedFocus,
  useBusyFocus,
} from '../navigation-focus'
import { installationPreview, pageSession } from '../page-previews'
import { pendingPhoneSectionFocus, phoneLayoutKey, phoneSettingsFocusParam } from '../settings-paths'
import {
  installationUnread,
  revealSettingsSection,
  settingsSectionId,
  settingsSectionRequest,
} from '../settings-sections'
import { date } from '../time'
import { iconButton } from '../ui'
import { spaceNotesKey } from '../workspace-actions'

const route = useRoute()
const router = useRouter()
const installation = inject(installationKey, null)
const navigationDisabled = computed(() => Boolean(installation?.current.value?.disabled))
const section = computed(() => String(route.params.section || ''))
// Bare /settings shows Account on wide screens, and only the list of sections on phones.
const phone = inject(phoneLayoutKey)!
const spaceNotes = inject(spaceNotesKey)
const sectionList = ref<HTMLElement>()
onMounted(async () => {
  if (section.value)
    return
  const targetSection = pendingPhoneSectionFocus.get(router)
  pendingPhoneSectionFocus.delete(router)
  if (!phone.value || !targetSection)
    return

  await nextTick()
  const link = sectionList.value?.querySelector<HTMLAnchorElement>(`nav[aria-label="Settings sections"] a[href$="/settings/${targetSection}"]`)
  link?.focus({ preventScroll: true })
  link?.scrollIntoView({ block: 'nearest' })
})
// Once a panel has mounted (e.g., an active email sign-in challenge), keep it mounted across width resizes.
const panelInitialized = ref(Boolean(section.value || !phone.value))
const sectionPanel = ref<HTMLElement>()
const accountHeading = ref<HTMLElement>()
watch([section, phone], ([currentSection, isPhone]) => {
  if (currentSection || !isPhone)
    panelInitialized.value = true
})
watch([section, navigationDisabled, () => route.query[accountKeyboardFocusParam]], async ([currentSection, disabled, marker]) => {
  const accountArrival = centralAccount && currentSection === 'account' && marker === '1'
  if (!currentSection || (!accountArrival && !phone.value) || disabled)
    return

  await nextTick()
  if (section.value !== currentSection || navigationDisabled.value)
    return

  if (accountArrival && route.query[accountKeyboardFocusParam] === '1') {
    const unclaimed = focusIsUnclaimed(document) || document.activeElement?.matches('[data-account-menu-trigger]')
    const part = settingsSectionId('account', route.hash)
    if (unclaimed && part)
      settingsSectionRequest.value = { id: part, keyboard: true }
    else if (unclaimed)
      focusAndReveal(accountHeading.value)

    const query = { ...route.query }
    delete query[accountKeyboardFocusParam]
    await router.replace({ path: route.path, query, hash: route.hash })
  }
  else if (phone.value && focusIsUnclaimed(document)) {
    sectionPanel.value?.querySelector<HTMLButtonElement>('[data-settings-back]')?.focus({ preventScroll: true })
  }
}, { immediate: true })

// The parts of a page have their own address: a link to one brings it to the top, and leaving it returns there.
let stopRevealing: (() => void) | undefined
onBeforeUnmount(() => stopRevealing?.())
watch([sectionPanel, () => settingsSectionId(section.value || 'account', route.hash)], ([panel, id], [previousPanel, previousId]) => {
  stopRevealing?.()
  if (panel && id)
    stopRevealing = revealSettingsSection(panel, id, false)
  else if (panel && previousPanel && previousId)
    panel.closest('.page')?.scrollTo(0, 0)
}, { flush: 'post' })
watch([sectionPanel, settingsSectionRequest], ([panel, request]) => {
  if (!panel || !request)
    return

  settingsSectionRequest.value = undefined
  stopRevealing?.()
  stopRevealing = revealSettingsSection(panel, request.id, request.keyboard, () => focusNavigationDestination(panel.closest<HTMLElement>('.page') ?? panel, route.path))
}, { flush: 'post' })

const account = computed(() => installation?.current.value?.email)
const connectHelp = 'Add Cairn as a remote MCP server in your assistant’s connector settings.\n\nChoose OAuth authentication. You’ll sign in here and approve exactly what the assistant can access. Connect using the Streamable HTTP transport supported by Codex and other compatible MCP clients.'
const engines = [
  { id: 'codex', file: 'config.toml' },
  { id: 'claude', file: 'settings.json' },
  { id: 'opencode', file: 'opencode.jsonc' },
  { id: 'antigravity', file: 'settings.json' },
] as const
const tokenScopes = [
  { id: 'read', label: 'Read tasks, agents, skills, and run results' },
  { id: 'run', label: 'Start and cancel configured tasks' },
  { id: 'manage', label: 'Create and change tasks, profiles, and skills' },
]

// An installation awaiting an update cannot answer: its settings wait until it can.
const installationSettingsAvailable = computed(() => section.value === 'installation' && state.installationRole === 'owner' && !state.installationUpdateRequired)
const settings = ref<InstallationSettings>()
const grants = ref<any[]>([])
const audit = ref<AuditEntry[]>([])
const open = ref(false)
const confirmingIdentity = ref(false)
const confirmTokenButton = ref<InstanceType<typeof UiButton>>()
watch(confirmingIdentity, async (confirming) => {
  await nextTick()
  if (!confirming)
    restoreUnclaimedFocus(document, confirmTokenButton.value?.$el)
})
const label = ref('')
const scopes = ref(['read'])
const created = ref('')
const error = ref('')
const tokenError = ref('')
const grantError = ref('')
const copyError = ref('')
const creating = ref(false)
const copyTokenButton = ref<InstanceType<typeof UiButton>>()
useBusyFocus(() => creating.value, () => copyTokenButton.value?.$el)
const revoking = ref(new Set<string>())
const facts = computed(() => settings.value
  ? [
      { name: 'Version', values: [settings.value.version] },
      { name: 'Host concurrency (development)', values: [String(settings.value.concurrency)] },
      { name: 'Workspace roots', values: settings.value.workspaceRoots, code: true },
      { name: 'Global skills', values: [`${settings.value.home}/.agents/skills`], code: true },
    ]
  : [])

let loadId = 0
const accessReady = ref(false)
onBeforeUnmount(() => loadId++)

async function load() {
  const id = ++loadId
  try {
    const [installation, tokens, changes] = await Promise.all([
      getInstallationSettings(api, {}),
      api<any[]>('/tokens'),
      listAudit(api, {}),
    ])
    if (id !== loadId || !installationSettingsAvailable.value)
      return
    settings.value = beaconEntry ? { ...installation, mcpUrl: `${beaconOrigin}/mcp` } : installation
    installationPreview.save(settings.value)
    accessReady.value = true
    grants.value = tokens
    audit.value = changes.entries
    error.value = ''
  }
  catch (e) {
    if (id === loadId)
      error.value = (e as Error).message
  }
}

watchEffect(() => installationUnread.value = installationSettingsAvailable.value && !settings.value && Boolean(error.value))
onBeforeUnmount(() => installationUnread.value = false)

watch([installationSettingsAvailable, pageSession], ([available]) => {
  loadId++
  accessReady.value = false
  error.value = ''
  grantError.value = ''
  copyError.value = ''
  grants.value = []
  audit.value = []
  settings.value = available ? installationPreview.read() : undefined
}, { immediate: true, flush: 'sync' })

// Clear stale access immediately, but let the keyed router view unmount
// the previous section before starting a refresh on the new one.
watch([installationSettingsAvailable, pageSession], ([available]) => {
  if (available && state.authenticated && !state.signingOut)
    void load()
}, { immediate: true })

// Return to the section list this screen was opened from; a deep link has no such entry.
function backToSettings() {
  if (installationSubdomains && centralAccount && phone.value && section.value === 'account') {
    // The router carries this one-shot focus target into the installation's new document.
    void router.push({ path: '/settings', query: { [phoneSettingsFocusParam]: 'account' } })
    return
  }

  pendingPhoneSectionFocus.set(router, section.value)
  if (router.options.history.state.back === '/settings')
    router.back()
  else
    void router.push('/settings')
}

function newToken() {
  open.value = true
  created.value = ''
  confirmingIdentity.value = false
  label.value = ''
  scopes.value = ['read']
  tokenError.value = ''
}

function closeToken() {
  // Closing now would lose a token that is only shown once.
  if (creating.value)
    return

  open.value = false
  created.value = ''
  confirmingIdentity.value = false
  tokenError.value = ''
}

async function create() {
  if (creating.value)
    return

  creating.value = true
  tokenError.value = ''
  try {
    created.value = (
      await api('/tokens', {
        method: 'POST',
        body: JSON.stringify({ label: label.value, scopes: scopes.value }),
      })
    ).token
    void load()
  }
  catch (e) {
    tokenError.value = (e as Error).message
  }
  finally {
    creating.value = false
  }
}

async function revoke(id: string) {
  revoking.value.add(id)
  grantError.value = ''
  try {
    await api(`/tokens/${id}`, { method: 'DELETE' })
    await load()
    notify('Access revoked')
  }
  catch (e) {
    grantError.value = (e as Error).message
  }
  finally {
    revoking.value.delete(id)
  }
}

async function copy(value: string) {
  const failure = open.value ? tokenError : copyError
  failure.value = ''
  try {
    await navigator.clipboard.writeText(value)
    notify('Copied to clipboard')
  }
  catch {
    failure.value = 'Clipboard unavailable. Select and copy the value manually.'
  }
}
</script>

<template>
  <div class="mx-auto min-w-0 max-w-190">
    <!-- Wide windows already name the settings above their list of sections. -->
    <div class="page-heading" :class="section || !phone ? 'sr-only' : 'mb-5.25'">
      <h1 tabindex="-1" class="focus:outline-none">
        Settings
      </h1>
    </div>
    <UiAlert v-if="error" class="mt-0! mb-6!">
      {{ error }}
    </UiAlert>
    <!-- Wide screens list the sections in the settings sidebar; on phones bare /settings is that list. -->
    <div ref="sectionList" class="grid min-w-0 grid-cols-1">
      <SettingsNav
        v-if="!section && phone"
        variant="page"
        class="grid"
        :notes="spaceNotes"
      />
      <AppearanceSettings v-if="!section && phone" class="mt-7" />
      <div
        v-if="panelInitialized"
        v-show="section || !phone"
        ref="sectionPanel"
        class="grid min-w-0 grid-cols-1 gap-9 pb-10 phone:gap-7 phone:pb-0"
        :data-account-panel="section === 'account' ? '' : undefined"
        :data-installation-panel="section === 'installation' ? '' : undefined"
        :data-sensitive-panel="section === 'sensitive' ? '' : undefined"
        :data-responsive-nav-fallback="section ? undefined : '/settings/account'"
      >
        <button
          v-if="section"
          type="button"
          class="-mb-3 -ml-1.5 hidden min-h-11 items-center gap-1.5 justify-self-start rounded-lg px-1.5 text-sm text-muted hover:text-ink disabled:opacity-50 phone:inline-flex"
          :disabled="navigationDisabled"
          data-settings-back
          :data-responsive-nav="`/settings/${section}`"
          @click="backToSettings"
        >
          <Icon :name="ArrowLeft" :size="16" />
          Back to settings
        </button>
        <template v-if="section === 'account' || !section">
          <section class="flex min-w-0 flex-wrap items-center gap-x-5 gap-y-3" :aria-label="account && !installationHost ? 'Profile' : undefined">
            <PersonMark v-if="account && !installationHost" :email="account" large />
            <div class="min-w-0 flex-1 basis-52">
              <h2 ref="accountHeading" tabindex="-1" class="text-[32px]! leading-tight! font-bold! tracking-[-0.03em]! outline-none phone:text-[27px]!">
                Account
              </h2>
              <p v-if="account && !installationHost" class="mt-0.5 text-[15px] wrap-anywhere text-muted">
                {{ account }}
              </p>
            </div>
            <UiButton v-if="installationHost" class="rounded-full" @click="redirect(accountSettingsUrl(installationHost, false, state.accountId, state.installationId, $event.detail === 0))">
              Open account settings
            </UiButton>
            <slot v-else name="account-action" />
          </section>
          <slot v-if="!installationHost" name="account" />
          <AppearanceSettings id="appearance" />
          <slot v-if="!installationHost" name="account-end" />
        </template>
        <template v-else-if="section === 'sensitive'">
          <div>
            <h2 class="text-[32px]! leading-tight! font-bold! tracking-[-0.03em]! text-danger phone:text-[27px]!">
              Sensitive zone
            </h2>
            <p class="mt-1 text-[15px] text-muted">
              What is done here changes who can reach this installation.
            </p>
          </div>
          <slot name="sensitive" />
        </template>
        <template v-else-if="section === 'installation'">
          <slot name="installation-heading">
            <h2 class="text-[32px]! leading-tight! font-bold! tracking-[-0.03em]! phone:text-[27px]!">
              Installation
            </h2>
          </slot>
          <slot name="installation" />
          <template v-if="settings && installationSettingsAvailable">
            <SettingsSection
              title="Coding agent defaults"
              help="Native settings shared by this installation. Agents can personalize their own configuration."
              bare
            >
              <div class="grid grid-cols-1 gap-3 @min-[420px]:grid-cols-2">
                <RouterLink
                  v-for="engine in engines"
                  :key="engine.id"
                  :to="`/settings/coding-agents/${engine.id}`"
                  class="flex min-w-0 items-center gap-3.5 rounded-[20px] border border-line bg-surface p-4 transition-colors hover:border-control hover:bg-hover"
                >
                  <span class="grid size-9.5 shrink-0 place-items-center rounded-xl bg-variant" :class="brands[engine.id].text" aria-hidden="true"><Icon :name="brands[engine.id].icon" :size="18" /></span>
                  <span class="min-w-0"><span class="block text-sm font-semibold">{{ providers[engine.id].label }}</span><span class="mt-0.5 block truncate font-mono text-xs text-muted">{{ engine.file }}</span></span>
                </RouterLink>
              </div>
            </SettingsSection>
            <SettingsSection
              title="Connect from ChatGPT or Claude"
              :help="connectHelp"
            >
              <div class="grid min-w-0 grid-cols-1 gap-3 py-5">
                <label>MCP server URL
                  <span class="relative block">
                    <input
                      :value="settings.mcpUrl"
                      readonly
                      class="pr-12!"
                      aria-label="MCP server URL"
                    ><button
                      type="button"
                      class="absolute! top-1/2 right-1.5 -translate-y-1/2 phone:right-0"
                      :class="[iconButton]"
                      aria-label="Copy MCP URL"
                      title="Copy MCP URL"
                      @click="copy(settings.mcpUrl)"
                    >
                      <Icon :name="Copy" :size="17" />
                    </button>
                  </span></label>
                <UiAlert v-if="copyError" class="my-0!">
                  {{ copyError }}
                </UiAlert>
              </div>
            </SettingsSection>
            <SettingsSection
              title="Access tokens and connected apps"
              help="Review and revoke access without disconnecting your agent accounts."
              anchor="tokens"
            >
              <template #action>
                <UiButton size="small" class="rounded-full" @click="newToken">
                  <Icon :name="Plus" :size="15" />New token
                </UiButton>
              </template>
              <p v-if="!accessReady" role="status" class="py-4 text-[13px] text-muted">
                {{ error ? 'What has access could not be read.' : 'Loading clients…' }}
              </p>
              <ul v-else-if="grants.length">
                <SettingsRow
                  v-for="grant in grants"
                  :key="grant.id"
                  tag="li"
                  :icon="KeyRound"
                  :label="grant.label"
                  :detail="`${grant.scopes.join(' · ')} · ${grant.clientId === 'personal' ? 'Personal token' : 'Connected app'}`"
                >
                  <UiButton
                    variant="danger-outline"
                    size="small"
                    class="rounded-full"
                    :disabled="revoking.has(grant.id)"
                    :aria-label="`Revoke ${grant.label}`"
                    @click="revoke(grant.id)"
                  >
                    Revoke
                  </UiButton>
                </SettingsRow>
              </ul>
              <p v-else class="py-4 text-[13px] text-muted">
                No external clients have access yet.
              </p>
              <UiAlert v-if="grantError" class="mt-0! mb-4!">
                {{ grantError }}
              </UiAlert>
            </SettingsSection>
            <TaskStorageSettings />
            <BuildCacheSettings />
            <ChatPlanSettings />
            <ConversationRetentionSettings />
            <SettingsSection
              title="Worker environment"
              help="Infrastructure settings are configured through your deployment environment."
            >
              <dl class="text-[13px]">
                <div v-for="fact in facts" :key="fact.name" class="grid grid-cols-1 gap-x-5 gap-y-1 border-t border-line py-3.5 first:border-t-0 @min-[460px]:grid-cols-[180px_minmax(0,1fr)]">
                  <dt class="text-muted">
                    {{ fact.name }}
                  </dt>
                  <dd class="grid min-w-0 gap-1">
                    <component
                      :is="fact.code ? 'code' : 'span'"
                      v-for="value in fact.values"
                      :key="value"
                      class="wrap-anywhere text-ink"
                    >
                      {{ value }}
                    </component>
                  </dd>
                </div>
              </dl>
            </SettingsSection>
            <SettingsSection title="Recent changes" anchor="changes">
              <ul class="text-[13px]">
                <li v-for="item in audit.slice(0, 20)" :key="item.id" class="flex flex-wrap justify-between gap-x-4 gap-y-1 border-t border-line py-3 first:border-t-0">
                  <span class="wrap-anywhere">{{ item.action.replaceAll(".", " · ") }}</span><time class="text-muted" :datetime="new Date(item.createdAt).toISOString()">{{ date(item.createdAt) }}</time>
                </li>
              </ul>
              <p v-if="!audit.length" class="py-4 text-[13px] text-muted">
                {{ accessReady ? 'Workspace changes will be recorded here.' : error ? 'Recent changes could not be read.' : 'Loading recent changes…' }}
              </p>
            </SettingsSection>
          </template>
        </template>
      </div>
    </div>
  </div>
  <Modal
    v-if="open"
    :title="created ? 'Save your access token' : 'Create an access token'"
    @close="closeToken"
  >
    <div class="settings-card px-6.5 py-6 text-sm phone:p-5">
      <AccountConfirmation
        v-if="confirmingIdentity"
        title="Confirm identity before creating an access token"
        return-label="Back to access token"
        @close="confirmingIdentity = false"
        @confirmed="confirmingIdentity = false; tokenError = ''"
      />
      <div v-if="created" class="grid min-w-0 grid-cols-1 gap-4">
        <div class="flex min-w-0 items-center gap-1">
          <p>Shown once. Store it securely.</p>
          <UiHelp about="this token" text="This token is shown once. Store it securely and use it as a Bearer token in your MCP client." />
        </div>
        <div class="token-display rounded-xl border border-line bg-inset p-4 font-mono text-[13px] wrap-anywhere">
          {{ created }}
        </div>
        <UiAlert v-if="tokenError" class="my-0!">
          {{ tokenError }}
        </UiAlert>
        <UiButton
          ref="copyTokenButton"
          variant="primary"
          class="justify-self-end rounded-full"
          @click="copy(created)"
        >
          <Icon :name="Copy" :size="16" />Copy token
        </UiButton>
      </div>
      <form
        v-else
        v-show="!confirmingIdentity"
        class="grid min-w-0 grid-cols-1 gap-5"
        @submit.prevent="create"
      >
        <label>Name<input
          v-model="label"
          required
          placeholder="e.g. My terminal assistant"
          autofocus
        ></label>
        <fieldset>
          <legend class="mb-1.5 text-[13px]! font-semibold! text-ink!">
            Permissions
          </legend>
          <label
            v-for="scope in tokenScopes"
            :key="scope.id"
            class="check py-1.75 text-[13px]! font-normal!"
          ><input v-model="scopes" type="checkbox" :value="scope.id">{{ scope.label }}</label>
        </fieldset>
        <UiAlert v-if="tokenError" class="my-0!">
          {{ tokenError }}
        </UiAlert>
        <div class="flex flex-wrap justify-end gap-2">
          <UiButton
            v-if="beaconEntry"
            ref="confirmTokenButton"
            class="rounded-full"
            @click="confirmingIdentity = true"
          >
            Confirm identity
          </UiButton>
          <UiButton
            variant="primary"
            type="submit"
            class="rounded-full"
            :disabled="creating || !scopes.length"
          >
            Create token
          </UiButton>
        </div>
      </form>
    </div>
  </Modal>
</template>
