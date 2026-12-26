<script setup lang="ts">
import type { AuditEntry } from '../../../../packages/contracts/generated/typescript/AuditEntry'
import type { InstallationSettings } from '../../../../packages/contracts/generated/typescript/InstallationSettings'
import { twMerge } from 'tailwind-merge'
import {
  computed,
  inject,
  nextTick,
  onBeforeUnmount,
  onMounted,
  ref,
  watch,
} from 'vue'
import { useRoute, useRouter } from 'vue-router'
import { getInstallationSettings } from '../../../../packages/contracts/generated/getInstallationSettings'
import { listAudit } from '../../../../packages/contracts/generated/listAudit'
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
import BuildCacheSettings from '../components/BuildCacheSettings.vue'
import ChatPlanSettings from '../components/ChatPlanSettings.vue'
import ConversationRetentionSettings from '../components/ConversationRetentionSettings.vue'
import Icon from '../components/Icon.vue'
import Modal from '../components/Modal.vue'
import SettingsNav from '../components/SettingsNav.vue'
import TaskStorageSettings from '../components/TaskStorageSettings.vue'
import ThemeControl from '../components/ThemeControl.vue'
import UiAlert from '../components/UiAlert.vue'
import UiButton from '../components/UiButton.vue'
import {
  Copy,
  ExternalLink,
  KeyRound,
  Plus,
} from '../icons'
import { installationKey } from '../installation-context'
import { focusAndReveal, focusIsUnclaimed } from '../navigation-focus'
import { installationPreview, pageSession } from '../page-previews'
import { pendingPhoneSectionFocus, phoneLayoutKey, phoneSettingsFocusParam } from '../settings-paths'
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
    if (focusIsUnclaimed(document) || document.activeElement?.matches('[data-account-menu-trigger]'))
      focusAndReveal(accountHeading.value)

    const query = { ...route.query }
    delete query[accountKeyboardFocusParam]
    await router.replace({ path: route.path, query, hash: route.hash })
  }
  else if (phone.value && focusIsUnclaimed(document)) {
    sectionPanel.value?.querySelector<HTMLButtonElement>('[data-settings-back]')?.focus({ preventScroll: true })
  }
}, { immediate: true })

// An installation awaiting an update cannot answer: its settings wait until it can.
const installationSettingsAvailable = computed(() => section.value === 'installation' && state.installationRole === 'owner' && !state.installationUpdateRequired)
const settings = ref<InstallationSettings>()
const grants = ref<any[]>([])
const audit = ref<AuditEntry[]>([])
const open = ref(false)
const confirmingIdentity = ref(false)
const label = ref('')
const scopes = ref(['read'])
const created = ref('')
const error = ref('')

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
  }
  catch (e) {
    if (id === loadId)
      error.value = (e as Error).message
  }
}

watch([installationSettingsAvailable, pageSession], ([available]) => {
  loadId++
  accessReady.value = false
  error.value = ''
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

async function create() {
  try {
    created.value = (
      await api('/tokens', {
        method: 'POST',
        body: JSON.stringify({ label: label.value, scopes: scopes.value }),
      })
    ).token
    await load()
  }
  catch (e) {
    error.value = (e as Error).message
  }
}

async function revoke(id: string) {
  try {
    await api(`/tokens/${id}`, { method: 'DELETE' })
    await load()
    notify('Access revoked')
  }
  catch (e) {
    error.value = (e as Error).message
  }
}

async function copy(value: string) {
  try {
    await navigator.clipboard.writeText(value)
    notify('Copied to clipboard')
  }
  catch {
    error.value = 'Clipboard unavailable. Select and copy the value manually.'
  }
}
</script>

<template>
  <div class="page-heading flex items-center justify-between gap-5 mb-[27px] phone:gap-2.5 phone:flex-wrap phone:mb-[21px]">
    <div>
      <h1 tabindex="-1" class="focus:outline-none">
        Settings
      </h1>
    </div>
  </div>
  <UiAlert v-if="error">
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
    <section
      v-if="!section && phone"
      class="panel border-b border-line overflow-hidden settings-section mt-6 mb-5.5 appearance-section px-0 py-5"
    >
      <div class="section-intro flex gap-[13px] items-start mb-6">
        <div><h2>Appearance</h2></div>
      </div>
      <ThemeControl />
      <p class="appearance-hint text-2xs text-muted mt-4">
        Saved in this browser. System follows your device’s appearance automatically.
      </p>
    </section>
    <div
      v-if="panelInitialized"
      v-show="section || !phone"
      ref="sectionPanel"
      class="min-w-0"
      :data-installation-panel="section === 'installation' ? '' : undefined"
      :data-sensitive-panel="section === 'sensitive' ? '' : undefined"
      :data-responsive-nav-fallback="section ? undefined : '/settings/account'"
    >
      <UiButton
        v-if="section"
        size="small"
        class="mb-5 hidden phone:inline-flex"
        :disabled="navigationDisabled"
        data-settings-back
        :data-responsive-nav="`/settings/${section}`"
        @click="backToSettings"
      >
        Back to settings
      </UiButton>
      <template v-if="section === 'account' || !section">
        <h2 ref="accountHeading" tabindex="-1" class="text-xl font-heading">
          Account
        </h2>
        <UiButton v-if="installationHost" @click="redirect(accountSettingsUrl(installationHost, false, state.accountId, state.installationId, $event.detail === 0))">
          Open account settings
        </UiButton>
        <slot v-else name="account" />
        <section class="panel border-b border-line overflow-hidden settings-section mb-5.5 appearance-section px-0 py-7 phone:py-5">
          <div class="section-intro flex gap-[17px] items-center mb-6 phone:items-start phone:gap-[13px]">
            <div><h2>Appearance</h2></div>
          </div>
          <ThemeControl />
          <p class="appearance-hint text-2xs text-muted mt-4">
            Saved in this browser. System follows your device’s appearance automatically.
          </p>
        </section>
      </template>
      <template v-else-if="section === 'sensitive'">
        <h2 class="mb-5 text-xl font-heading text-danger">
          Sensitive zone
        </h2>
        <slot name="sensitive" />
      </template>
      <template v-else-if="section === 'installation'">
        <slot name="installation-heading">
          <h2 class="text-xl font-heading">
            Installation
          </h2>
        </slot>
        <slot name="installation" />
        <template v-if="settings && installationSettingsAvailable">
          <section class="@container border-b border-line py-7">
            <h2 class="text-lg font-heading">
              Coding agent defaults
            </h2>
            <p class="mt-2 text-sm text-muted">
              Native settings shared by this installation. Agents can personalize their own configuration.
            </p>
            <div class="mt-5 grid grid-cols-1 gap-3 @min-[420px]:grid-cols-2">
              <RouterLink
                v-for="engine in [{ id: 'codex', name: 'Codex', file: 'config.toml' }, { id: 'claude', name: 'Claude Code', file: 'settings.json' }, { id: 'opencode', name: 'OpenCode', file: 'opencode.jsonc' }, { id: 'antigravity', name: 'Antigravity', file: 'settings.json' }]"
                :key="engine.id"
                :to="`/settings/coding-agents/${engine.id}`"
                class="rounded-xl border border-line bg-surface p-4 transition-colors hover:border-accent hover:bg-soft"
              >
                <span class="block text-sm font-semibold">{{ engine.name }}</span><span class="mt-2 block font-mono text-2xs text-muted">{{ engine.file }}</span>
              </RouterLink>
            </div>
          </section>
          <section class="panel border-b border-line overflow-hidden settings-section mb-5.5 px-0 py-7 phone:py-5">
            <div class="section-intro flex gap-[17px] items-center mb-6 phone:items-start phone:gap-[13px]">
              <span class="resource-avatar w-11.5 h-11.5 bg-soft text-accent grid place-items-center rounded-xl border border-line"><Icon :name="ExternalLink" :size="22" /></span>
              <div>
                <h2>Connect from ChatGPT or Claude</h2>
                <p>
                  Add Cairn as a remote MCP server in your assistant’s connector
                  settings.
                </p>
              </div>
            </div>
            <label>MCP server URL
              <div class="copy-field flex border border-line rounded-lg items-center pr-[5px]">
                <input
                  :value="settings.mcpUrl"
                  readonly
                  aria-label="MCP server URL"
                ><button
                  :class="twMerge(iconButton, 'icon-button')"
                  aria-label="Copy MCP URL"
                  @click="copy(settings.mcpUrl)"
                >
                  <Icon :name="Copy" :size="17" />
                </button></div></label>
            <div class="inline-note bg-surface rounded-lg text-xs leading-[1.7] text-muted px-[15px] py-[13px]">
              Choose OAuth authentication. You’ll sign in here and approve exactly
              what the assistant can access. Connect using the Streamable HTTP
              transport supported by Codex and other compatible MCP clients.
            </div>
          </section>
          <section class="panel border-b border-line overflow-hidden settings-section mb-5.5 px-0 py-7 phone:py-5">
            <header class="panel-heading flex justify-between items-center gap-[15px] pt-[23px] pb-5 px-6 phone:p-[19px]">
              <div>
                <h2>Connected clients & access tokens</h2>
                <p>
                  Review and revoke access without disconnecting your agent accounts.
                </p>
              </div>
              <UiButton
                size="small"
                @click="
                  open = true;
                  created = '';
                  confirmingIdentity = false;
                  label = '';
                  scopes = ['read'];
                "
              >
                <Icon :name="Plus" :size="15" />New token
              </UiButton>
            </header>
            <p v-if="!accessReady && !error" role="status">
              Loading clients…
            </p>
            <div v-else-if="grants.length" class="grants-list">
              <div v-for="grant in grants" :key="grant.id">
                <Icon :name="KeyRound" :size="19" />
                <div class="grow flex-1 min-w-0">
                  <strong>{{ grant.label }}</strong><small>{{ grant.scopes.join(" · ") }} ·
                    {{
                      grant.clientId === "personal"
                        ? "Personal token"
                        : "OAuth client"
                    }}</small>
                </div>
                <UiButton variant="danger-outline" size="small" @click="revoke(grant.id)">
                  Revoke
                </UiButton>
              </div>
            </div>
            <p v-else-if="accessReady" class="muted text-muted">
              No external clients have access yet.
            </p>
          </section>
          <TaskStorageSettings />
          <BuildCacheSettings />
          <ChatPlanSettings />
          <ConversationRetentionSettings />
          <section class="panel border-b border-line overflow-hidden settings-section mb-5.5 px-0 py-7 phone:py-5">
            <h2>Worker environment</h2>
            <dl class="settings-facts grid grid-cols-[160px_1fr] gap-[17px] text-xs phone:grid-cols-[95px_minmax(0,_1fr)] phone:text-xs mx-0 my-[25px]">
              <dt>Version</dt>
              <dd>{{ settings.version }}</dd>
              <dt>Host concurrency (development)</dt>
              <dd>{{ settings.concurrency }}</dd>
              <dt>Workspace roots</dt>
              <dd>
                <code v-for="root in settings.workspaceRoots" :key="root">{{
                  root
                }}</code>
              </dd>
              <dt>Global skills</dt>
              <dd>
                <code>{{ settings.home }}/.agents/skills</code>
              </dd>
            </dl>
            <p class="muted text-muted">
              Infrastructure settings are configured through your deployment
              environment.
            </p>
          </section>
          <section class="panel border-b border-line overflow-hidden settings-section mb-5.5 px-0 py-7 phone:py-5">
            <h2>Recent changes</h2>
            <div class="audit-list mt-4.5">
              <div v-for="item in audit.slice(0, 20)" :key="item.id">
                <span>{{ item.action.replaceAll(".", " · ") }}</span><time>{{ date(item.createdAt) }}</time>
              </div>
              <p v-if="accessReady && !audit.length" class="muted text-muted">
                Workspace changes will be recorded here.
              </p>
            </div>
          </section>
        </template>
      </template>
    </div>
  </div>
  <Modal
    v-if="open"
    :title="created ? 'Save your access token' : 'Create an access token'"
    @close="
      open = false;
      created = '';
      confirmingIdentity = false;
    "
  >
    <div class="modal-body px-6.5 py-6 phone:p-5">
      <AccountConfirmation
        v-if="confirmingIdentity"
        title="Confirm identity before creating an access token"
        return-label="Back to access token"
        @close="confirmingIdentity = false"
        @confirmed="confirmingIdentity = false; error = ''"
      />
      <template v-if="created">
        <p>
          This token is shown once. Store it securely and use it as a Bearer
          token in your MCP client.
        </p>
        <div class="token-display bg-surface border border-line font-mono wrap-anywhere rounded-lg p-[15px] mx-0 my-4.5">
          {{ created }}
        </div>
        <UiButton @click="copy(created)">
          <Icon :name="Copy" :size="16" />Copy token
        </UiButton>
      </template>
      <form
        v-else
        v-show="!confirmingIdentity"
        class="token-form"
        @submit.prevent="create"
      >
        <label>Name<input
          v-model="label"
          required
          placeholder="e.g. My terminal assistant"
          autofocus
        ></label>
        <fieldset>
          <legend>Permissions</legend>
          <label
            v-for="scope in [
              {
                id: 'read',
                label: 'Read tasks, agents, skills, and run results',
              },
              { id: 'run', label: 'Start and cancel configured tasks' },
              {
                id: 'manage',
                label: 'Create and change tasks, profiles, and skills',
              },
            ]"
            :key="scope.id"
            class="checkbox flex-row items-center gap-2 text-xs font-normal phone:text-xs phone:leading-[1.6] mx-0 my-[9px]"
          ><input v-model="scopes" type="checkbox" :value="scope.id">{{
            scope.label
          }}</label>
        </fieldset>
        <UiAlert v-if="error">
          {{ error }}
        </UiAlert>
        <UiButton v-if="beaconEntry" @click="confirmingIdentity = true">
          Confirm identity
        </UiButton>
        <UiButton variant="primary" type="submit" :disabled="!scopes.length">
          Create token
        </UiButton>
      </form>
    </div>
  </Modal>
</template>
