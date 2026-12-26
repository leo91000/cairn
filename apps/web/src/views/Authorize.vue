<script setup lang="ts">
import type { IconName } from '../icons'
import type { SelectOption } from '../select'
import {
  computed,
  nextTick,
  onMounted,
  ref,
  watch,
} from 'vue'
import { api, redirect } from '../api'
import AccountConfirmation from '../components/AccountConfirmation.vue'
import AuthStage from '../components/AuthStage.vue'
import CairnStones from '../components/CairnStones.vue'
import Icon from '../components/Icon.vue'
import SettingsRow from '../components/SettingsRow.vue'
import UiAlert from '../components/UiAlert.vue'
import UiButton from '../components/UiButton.vue'
import UiSwitch from '../components/UiSwitch.vue'
import VirtualSelect from '../components/VirtualSelect.vue'
import {
  ArrowRight,
  Eye,
  House,
  Lock,
  Monitor,
  Pencil,
  ShieldCheck,
  Terminal,
  TriangleAlert,
} from '../icons'
import { restoreUnclaimedFocus, useBusyFocus } from '../navigation-focus'

const props = defineProps<{ email?: string, currentInstallationId?: string }>()
const email = computed(() => props.email || '')

const parameters = Object.fromEntries(new URLSearchParams(location.search))
const details = ref<{
  client: {
    client_id: string
    client_name: string
    client_domain?: string
    redirect_uri: string
  }
  scopes: string[]
  installations: Array<{ id: string, name: string, online: boolean }>
  confirmationRequired?: boolean
}>()
const redirectUrl = computed(() => {
  try {
    return details.value?.client.redirect_uri ? new URL(details.value.client.redirect_uri) : null
  }
  catch {
    return null
  }
})
const isLocalRedirect = computed(() => {
  const host = redirectUrl.value?.hostname ?? ''
  return redirectUrl.value?.protocol === 'http:'
    && ['localhost', '127.0.0.1', '[::1]'].includes(host)
})
// The assistant wrote its own name: without direction marks or double quotes, it stays inside the quotes of the question.
const clientName = computed(() => (details.value?.client.client_name ?? '')
  .replace(/[\u061C\u200E\u200F\u202A-\u202E\u2066-\u2069]/g, '')
  .replace(/(?![‘’])\p{Quotation_Mark}|[\u02BA\u02EE\u2033\u2034\u2036\u2037\u2057\u275B-\u275E\u3003\u{1F676}-\u{1F678}]/gu, '\'')
  .replace(/['‘’]{2,}/g, '\''))
const clientInitial = computed(() => {
  const match = clientName.value.trim().match(/[\p{L}\p{N}]/u)
  return (match?.[0] ?? 'M').toUpperCase()
})
const loading = ref(true)
const error = ref('')
const busy = ref(false)
const installationId = ref('')
const installation = computed(() => details.value?.installations.find(item => item.id === installationId.value))
// Everything asked for is given unless the person takes some of it back.
const chosen = ref(new Set<string>())

function toggle(scope: string) {
  if (busy.value || (details.value?.scopes.length ?? 0) < 2)
    return
  if (!chosen.value.delete(scope))
    chosen.value.add(scope)
}

// Default to the installation the account last used, as Android defaults to its current one.
function defaultInstallation() {
  const choices = details.value?.installations ?? []
  return choices.find(item => item.id === props.currentInstallationId)?.id || choices[0]?.id || ''
}

const installationOptions = computed<SelectOption[]>(() => (details.value?.installations ?? []).map(item => ({
  value: item.id,
  label: item.name,
  status: { label: item.online ? 'Online' : 'Offline', tone: item.online ? 'success' : 'muted' },
})))
const confirmingIdentity = ref(false)
const confirmationRequired = ref(false)
const endpoint = '/mcp/oauth'

interface ScopePresentation {
  title: string
  description: string
  icon: IconName
  elevated: boolean
}

function presentScope(scope: string): ScopePresentation {
  if (scope === 'read') {
    return {
      title: 'Read',
      description: 'Read tasks, profiles, skills, and run results',
      icon: Eye,
      elevated: false,
    }
  }

  if (scope === 'run') {
    return {
      title: 'Full execution',
      description: 'Start and cancel tasks in YOLO mode with full access on the worker',
      icon: Terminal,
      elevated: true,
    }
  }

  return {
    title: 'Manage',
    description: 'Create, edit, and delete installation data, and configure agent access and integrations',
    icon: Pencil,
    elevated: false,
  }
}

onMounted(async () => {
  try {
    const preview = await api(`${endpoint}/preview`, {
      method: 'POST',
      body: JSON.stringify(parameters),
    })
    // A right asked for twice is one choice.
    details.value = { ...preview, scopes: [...new Set<string>(preview.scopes)] }
    installationId.value = defaultInstallation()
    chosen.value = new Set(details.value?.scopes)
    confirmationRequired.value = Boolean(details.value?.confirmationRequired)
  }
  catch (e) {
    error.value = (e as Error).message
  }
  finally {
    loading.value = false
  }
})

// The consent reads the request again: fewer rights are a request for only these.
function requested() {
  const scopes = details.value?.scopes ?? []
  return chosen.value.size === scopes.length
    ? parameters
    : { ...parameters, scope: scopes.filter(scope => chosen.value.has(scope)).join(' ') }
}

const confirmButton = ref<InstanceType<typeof UiButton>>()
const allowButton = ref<InstanceType<typeof UiButton>>()
const question = ref<HTMLElement>()
useBusyFocus(() => busy.value, () => confirmButton.value?.$el || allowButton.value?.$el)
watch(confirmingIdentity, async (confirming) => {
  if (confirming)
    return

  await nextTick()
  restoreUnclaimedFocus(document, confirmButton.value?.$el) || restoreUnclaimedFocus(document, allowButton.value?.$el) || restoreUnclaimedFocus(document, question.value)
}, { flush: 'post' })

async function consent(approved: boolean) {
  busy.value = true
  error.value = ''
  try {
    const result = await api(`${endpoint}/consent`, {
      method: 'POST',
      body: JSON.stringify({ parameters: approved ? requested() : parameters, approved, installationId: installationId.value }),
    })
    redirect(result.redirect)
  }
  catch (e) {
    const message = (e as Error).message
    error.value = message
    if (/confirm your identity/i.test(message))
      confirmationRequired.value = true
    busy.value = false
  }
}

function handleConfirmed() {
  confirmingIdentity.value = false
  confirmationRequired.value = false
  error.value = ''
}
</script>

<template>
  <AuthStage label="Connect an assistant" :busy="busy || loading">
    <div class="flex flex-col items-center text-center">
      <div class="mb-4 flex items-center justify-center gap-3.5" aria-hidden="true">
        <span class="grid size-15 place-items-center rounded-[19px] bg-surface font-heading text-2xl font-bold text-ink shadow-lift">
          {{ details ? clientInitial : 'M' }}
        </span>
        <Icon :name="ArrowRight" :size="20" class="text-muted" />
        <span class="grid size-15 place-items-center rounded-[19px] bg-surface shadow-lift"><CairnStones class="w-10.5" /></span>
      </div>
      <h1 ref="question" tabindex="-1" class="text-[30px]! outline-none leading-tight! font-bold! tracking-[-0.03em]! wrap-anywhere phone:text-[25px]!">
        <template v-if="details">
          Let “<bdi>{{ clientName }}</bdi>” into <bdi>{{ installation?.name || 'Cairn' }}</bdi>?
        </template>
        <template v-else>
          Connect an assistant
        </template>
      </h1>
      <p v-if="details" class="mt-2 text-[15px] leading-relaxed text-muted">
        It asks for what is below. You can take it back at any time in Settings.
      </p>
      <p v-else-if="loading" role="status" class="mt-2 text-[15px] text-muted">
        Loading authorization request…
      </p>
    </div>

    <div v-if="error && !details" class="mt-6 grid gap-5">
      <UiAlert class="my-0!">
        {{ error }}
      </UiAlert>
      <a href="/" class="mx-auto inline-flex min-h-11 items-center rounded-full border border-line bg-surface px-5 text-sm font-semibold text-ink hover:bg-hover focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-accent">Open Cairn</a>
    </div>

    <div v-if="details" class="mt-5 grid min-w-0 grid-cols-1 gap-3.5">
      <div role="alert" class="rounded-[20px] border border-warning/35 bg-warning-surface/70 p-4">
        <p class="flex flex-wrap items-center gap-x-1.5 gap-y-1 text-[13px]">
          <Icon :name="TriangleAlert" :size="15" class="text-warning" />
          <strong class="font-bold text-warning">Unverified client</strong>
          <span class="text-warning">Its name was not checked by Cairn.</span>
        </p>
        <dl class="mt-3 grid min-w-0 grid-cols-1 gap-2.5 rounded-xl border border-line bg-surface px-3.5 py-3 text-[13px]">
          <div v-if="details.client.client_domain" class="flex min-w-0 flex-wrap items-baseline gap-x-2">
            <dt class="text-muted">
              Client domain
            </dt>
            <dd>
              <bdi dir="ltr" class="block font-mono font-semibold wrap-anywhere text-ink">{{ details.client.client_domain }}</bdi>
            </dd>
          </div>
          <div class="min-w-0">
            <dt class="flex flex-wrap items-center gap-1.5 text-muted">
              <Icon :name="isLocalRedirect ? Monitor : Lock" :size="13" />
              Redirect destination
              <span class="rounded-full bg-variant px-2 py-0.5 text-[11px] font-semibold text-ink">{{ isLocalRedirect ? 'Local app' : 'HTTPS' }}</span>
            </dt>
            <dd class="mt-0.5">
              <bdi dir="ltr" class="block font-mono font-semibold wrap-anywhere text-ink">{{ details.client.redirect_uri }}</bdi>
            </dd>
          </div>
        </dl>
        <p class="mt-3 text-[13px] leading-relaxed text-warning">
          Continue only if you trust this redirect destination.
        </p>
      </div>

      <div class="settings-card min-w-0 rounded-[20px] border border-line bg-surface px-5 shadow-card phone:px-4">
        <div v-if="details.installations.length !== 1" class="border-b border-line py-4">
          <VirtualSelect
            v-model="installationId"
            label="Installation"
            :options="installationOptions"
            :disabled="busy"
          />
          <p v-if="!details.installations.length" class="mt-2 text-[13px] text-muted">
            Add an installation before granting access.
          </p>
        </div>
        <SettingsRow
          v-else-if="installation"
          :icon="House"
          label="Installation"
          :detail="installation.name"
          class="border-b!"
        >
          <span class="rounded-full px-2.5 py-1 text-xs font-semibold" :class="installation.online ? 'bg-success-surface text-success' : 'bg-variant text-muted'">{{ installation.online ? 'Online' : 'Offline' }}</span>
        </SettingsRow>
        <ul aria-label="Requested permissions">
          <SettingsRow v-for="scope in details.scopes" :key="scope" tag="li">
            <template #mark>
              <Icon :name="presentScope(scope).icon" :size="19" :class="presentScope(scope).elevated ? 'text-coral' : 'text-muted'" />
            </template>
            <template #label>
              <p class="flex flex-wrap items-center gap-2 text-sm font-semibold text-ink" :class="{ 'cursor-pointer': details.scopes.length > 1 }" @click="toggle(scope)">
                <span>{{ presentScope(scope).title }}</span>
                <span v-if="presentScope(scope).elevated" class="rounded-full bg-coral-soft px-2 py-0.5 text-[11px] font-bold text-danger">Elevated access</span>
              </p>
            </template>
            <template #detail>
              <p class="mt-0.5 text-[13px] leading-relaxed text-muted">
                {{ presentScope(scope).description }}
              </p>
            </template>
            <UiSwitch
              v-if="details.scopes.length > 1"
              :model-value="chosen.has(scope)"
              :label="`Allow ${presentScope(scope).title}`"
              :disabled="busy"
              @update:model-value="toggle(scope)"
            />
          </SettingsRow>
        </ul>
      </div>

      <div v-if="confirmingIdentity" class="settings-card rounded-[20px] border border-line bg-surface p-5 phone:p-4">
        <AccountConfirmation
          title="Confirm identity before granting access to this assistant"
          return-label="Cancel confirmation"
          @close="confirmingIdentity = false"
          @confirmed="handleConfirmed"
        />
      </div>
      <div v-else-if="confirmationRequired" class="flex flex-wrap items-center gap-x-4 gap-y-3 rounded-[20px] border border-line bg-surface px-5 py-4 phone:px-4">
        <Icon :name="ShieldCheck" :size="19" class="shrink-0 text-accent" />
        <div class="min-w-0 flex-1 basis-44">
          <p class="text-sm font-semibold text-ink">
            Identity confirmation required
          </p>
          <p class="mt-0.5 text-[13px] leading-relaxed text-muted">
            Verify your session with a passkey or email code before allowing access.
          </p>
        </div>
        <UiButton
          ref="confirmButton"
          size="small"
          class="rounded-full"
          :disabled="busy"
          @click="confirmingIdentity = true"
        >
          Confirm identity
        </UiButton>
      </div>
      <p v-else class="flex items-center justify-center gap-2 text-[13px] font-semibold text-success">
        <Icon :name="ShieldCheck" :size="16" class="shrink-0" />
        Identity confirmed
      </p>

      <UiAlert v-if="error" class="my-0!">
        {{ error }}
      </UiAlert>
      <div class="flex flex-wrap gap-2.5">
        <UiButton class="h-12 flex-1 basis-36 rounded-full bg-surface" :disabled="busy || confirmingIdentity" @click="consent(false)">
          Refuse
        </UiButton>
        <UiButton
          ref="allowButton"
          variant="primary"
          class="h-12 flex-1 basis-36 rounded-full"
          :disabled="busy || confirmationRequired || !installationId || !chosen.size"
          @click="consent(true)"
        >
          {{ chosen.size === details.scopes.length ? 'Allow access' : chosen.size ? `Allow the ${chosen.size} selected` : 'Choose what to allow' }}
        </UiButton>
      </div>
    </div>

    <template v-if="email" #footer>
      <p class="wrap-anywhere">
        Signed in as {{ email }}
      </p>
    </template>
  </AuthStage>
</template>
