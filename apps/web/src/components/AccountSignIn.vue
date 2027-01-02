<script setup lang="ts">
import type {
  Account,
  ApiKeyProvider,
  Provider,
  SignIn,
} from '../../../../packages/contracts/accounts'
import type { AccountsState } from '../accounts'
import { computed, ref, watch } from 'vue'
import { providers } from '../../../../packages/contracts/accounts'
import { listCodingAgentAccountProviders } from '../../../../packages/contracts/generated/listCodingAgentAccountProviders'
import {
  antigravityTermsNotice,
  brands,
  connectsWithKey,
  credentialsProject,
  googleAccount,
  googleCloudKey,
} from '../accounts'
import { api, notify } from '../api'
import { engineFor, engines, grokBuild } from '../engine-cards'
import {
  ArrowUpRight,
  Check,
  Copy,
  LoaderCircle,
} from '../icons'
import { focusAndReveal, focusIsUnclaimed } from '../navigation-focus'
import { buttonBase, buttonSizes, buttonVariants } from '../ui'
import Icon from './Icon.vue'
import Modal from './Modal.vue'
import ProviderMark from './ProviderMark.vue'
import UiAlert from './UiAlert.vue'
import UiButton from './UiButton.vue'
import UiHelp from './UiHelp.vue'

// Adds an account or signs one in again, with the same steps for every coding agent: the
// beacon page opens in a new tab and this window follows until the account is verified.
const props = defineProps<{
  accounts: AccountsState
  form?: boolean
  provider?: Provider
  account?: Account
}>()
const emit = defineEmits<{ close: [] }>()
const chosen = ref<Provider>(props.provider ?? 'codex')
const apiKey = ref('')
// Only key and credential accounts open this sheet to reconnect; sign-in accounts reconnect directly.
const modelProvider = ref(props.account?.modelProvider ?? 'opencode')
const keyProviders = ref<ApiKeyProvider[]>([])
const providerError = ref('')
const loadingProviders = ref(false)
const acp = computed(() => chosen.value === 'acp')
const search = ref('')
const catalog = ref<ApiKeyProvider[]>([])
const catalogError = ref('')
const loadingCatalog = ref(false)

async function loadCatalog() {
  loadingCatalog.value = true
  catalogError.value = ''
  try {
    const result = await listCodingAgentAccountProviders(api, { provider: 'acp' })
    if (result.kind === 'unsupported')
      throw new Error(result.message)
    catalog.value = result.providers
  }
  catch (error) {
    catalogError.value = (error as Error).message || 'Try again.'
  }
  finally {
    loadingCatalog.value = false
  }
}

if (props.form && (!props.account || acp.value))
  void loadCatalog()

const cards = computed(() => [
  ...(Object.keys(providers) as Provider[]).filter(key => key !== 'acp').map(key => ({
    key,
    ...providers[key],
    engine: undefined,
    disabled: false,
  })),
  ...engines.filter(engine => catalog.value.some(item => item.id === engine.id)).map(engine => ({
    key: 'acp' as const,
    ...engine,
    engine,
    disabled: engine.id.startsWith('qualification-only-'),
  })),
  {
    key: 'acp' as const,
    label: 'Other ACP engine',
    subscription: 'Custom configuration',
    engine: undefined,
    disabled: false,
  },
])

const direct = computed(() => acp.value ? engineFor(modelProvider.value) : undefined)
const editedName = ref<string>()
const name = computed({
  get() {
    if (props.account)
      return props.account.name
    if (editedName.value !== undefined)
      return editedName.value
    const label = direct.value?.label
    if (!label)
      return ''

    const used = new Set(props.accounts.accounts.value.filter(item => item.provider === 'acp').map(item => item.name.toLowerCase()))
    let candidate: string = label
    for (let n = 2; used.has(candidate.toLowerCase()); n++)
      candidate = `${label} ${n}`
    return candidate
  },
  set(value: string) {
    editedName.value = value
  },
})

function choose(provider: Provider, id?: string) {
  if (chosen.value === provider && direct.value?.id === id)
    return
  chosen.value = provider
  if (provider === 'acp') {
    search.value = ''
    modelProvider.value = id ?? ''
  }
}

const profiles = computed(() => {
  if (props.account || direct.value)
    return catalog.value.filter(item => item.id === modelProvider.value)
  const words = search.value.trim().toLowerCase().split(/\s+/)
  return catalog.value.filter(item => !engineFor(item.id) && words.every(word => [item.id, item.name].some(value => value.toLowerCase().includes(word))))
})

function profileName(item: ApiKeyProvider) {
  return item.name.includes(' · manifest ') ? `${item.name.split(' · manifest ')[0]} · ${item.id.replace(/^local-/, '').slice(0, 12)}` : item.name
}

function qualificationOnly(item: ApiKeyProvider) {
  return item.id.startsWith('qualification-only-')
}

const profile = computed(() => profiles.value.find(item => item.id === modelProvider.value && !qualificationOnly(item)))
watch(search, () => {
  if (acp.value && !props.account && !profile.value)
    modelProvider.value = ''
})
// Antigravity offers a Gemini API key, Google Cloud credentials or a Google account sign-in.
const offersChoice = computed(() => providers[chosen.value].connection === 'choice')
const choices = computed(() => offersChoice.value
  ? [
      ...keyProviders.value.map(item => ({
        id: item.id,
        name: item.id === 'google-cloud' ? 'Google Cloud credentials' : item.id === 'gemini' ? 'Gemini API key' : item.name,
        description: item.id === 'google-cloud' ? 'JSON file, project and region' : 'Recommended. A key from Google AI Studio.',
      })),
      { id: googleAccount, name: 'Google account', description: 'For your own use only' },
    ]
  : [])
const grok = computed(() => acp.value && modelProvider.value === grokBuild)
const usesKey = computed(() => connectsWithKey(chosen.value, offersChoice.value || acp.value ? modelProvider.value : null))
const usesCredentials = computed(() => offersChoice.value && modelProvider.value === 'google-cloud')
const signsInWithGoogle = computed(() => chosen.value === 'antigravity' && modelProvider.value === googleAccount)
const credentialsHelp = 'Service account or authorized-user JSON, with a project and region.\n\nThe credentials are encrypted on your installation and used only for Antigravity runs. Antigravity doesn’t report usage.'
const keyHelp = computed(() => {
  if (acp.value)
    return 'This instance gets its own encrypted key. The selected engine receives it during runs. Only connect engines you trust. Cairn does not reuse Antigravity credentials.'
  const usage = modelProvider.value === 'opencode-go'
    ? 'OpenCode Go usage is checked automatically.'
    : chosen.value === 'antigravity' ? 'Antigravity doesn’t report usage.' : 'Provider usage isn’t reported here.'
  return `The key is encrypted on your installation and used only for this model provider. ${usage}\n\nModel access is checked when you send a message. Your provider’s plan, balance and Privacy settings still apply.`
})
const credentials = ref('')
const project = ref('')
const location = ref('')
const credentialsError = ref('')
let pendingFile: File | undefined
const detectedProject = computed(() => credentialsProject(credentials.value))
const keyReady = computed(() => usesCredentials.value ? !!credentials.value.trim() : !!apiKey.value.trim())
const code = ref('')
const submitted = ref(false)
const copied = ref(false)
const copyError = ref('')
const waits = (signIn: SignIn | null) => signIn?.state === 'pending' || signIn?.state === 'failed'
// Opened for a sign-in that already waits, this window follows whichever is current. Opened with its form, it
// follows only the one it starts: another, started elsewhere, must neither replace the form nor be cancelled with it.
const started = ref<string>()
const followed = computed(() => {
  const signIn = props.accounts.signIn.value
  return signIn && (!props.form || signIn.accountId === started.value) ? signIn : null
})
const flow = computed(() => waits(followed.value) ? followed.value : null)
const busy = computed(() => props.accounts.busy.value)
const canSubmit = computed(() => {
  if (busy.value || (acp.value && (!profile.value || !name.value.trim())))
    return false
  if (acp.value)
    return grok.value || keyReady.value
  return !usesKey.value || (!loadingProviders.value && keyProviders.value.length > 0 && keyReady.value)
})
const title = computed(() => {
  if (!flow.value) {
    if (!props.account)
      return 'Add an account'
    return usesCredentials.value ? 'Replace credentials' : 'Replace API key'
  }

  if (flow.value.state === 'failed')
    return 'Let’s try that again'
  if (flow.value.provider === 'acp')
    return 'Connect your Grok account'
  return `Connect your ${flow.value.provider === 'antigravity' ? 'Google account' : providers[flow.value.provider].subscription}`
})
// The vendor whose page signs in and shows the authorization code to paste.
const codeVendor = computed(() => flow.value?.provider === 'antigravity' ? { page: 'Google', name: 'Google' } : { page: 'Anthropic', name: 'Claude' })
watch(chosen, async (value, previous, onCleanup) => {
  pendingFile = undefined
  apiKey.value = ''
  search.value = ''
  if (previous === 'acp')
    modelProvider.value = ''
  providerError.value = ''
  keyProviders.value = []
  loadingProviders.value = false
  if (value === 'acp' || providers[value].connection === 'oauth')
    return
  let current = true
  onCleanup(() => {
    current = false
  })
  loadingProviders.value = true
  try {
    const result = await listCodingAgentAccountProviders(api, { provider: value })
    if (result.kind === 'unsupported')
      throw new Error(result.message)
    const values = result.providers
    if (current) {
      keyProviders.value = values
      const signsIn = providers[value].connection === 'choice' && modelProvider.value === googleAccount
      if (!signsIn && !values.some(item => item.id === modelProvider.value))
        modelProvider.value = values[0]?.id ?? ''
    }
  }
  catch (error) {
    if (current)
      providerError.value = (error as Error).message
  }
  finally {
    if (current)
      loadingProviders.value = false
  }
}, { immediate: true })
watch(modelProvider, () => {
  pendingFile = undefined
  apiKey.value = ''
  credentials.value = ''
  project.value = ''
  location.value = ''
  credentialsError.value = ''
})
watch(() => followed.value?.state, (state) => {
  if (state === 'complete')
    emit('close')
})
// Separate sources: each poll brings a new sign-in object, which must not reset the feedback.
watch([() => flow.value?.code, () => flow.value?.state], () => {
  copied.value = false
  copyError.value = ''
  submitted.value = false
})

function editCredentials() {
  pendingFile = undefined
  credentialsError.value = ''
}

async function readCredentials(event: Event) {
  const input = event.target as HTMLInputElement
  const file = input.files?.[0]
  if (!file)
    return

  pendingFile = file
  credentials.value = ''
  credentialsError.value = ''
  try {
    const text = await file.text()
    if (pendingFile === file)
      credentials.value = text
  }
  catch {
    if (pendingFile === file) {
      input.value = ''
      credentialsError.value = 'Could not read the file. Choose it again or paste the credentials JSON.'
    }
  }
  finally {
    if (pendingFile === file)
      pendingFile = undefined
  }
}

async function add() {
  if (!canSubmit.value)
    return
  const accountName = name.value.trim() || `${providers[chosen.value].label} account`
  if (usesKey.value) {
    let key = apiKey.value
    if (usesCredentials.value) {
      try {
        key = googleCloudKey({ credentials: credentials.value, project: project.value, location: location.value })
      }
      catch (error) {
        credentialsError.value = (error as Error).message
        return
      }
    }

    const saved = await props.accounts.connectKey(chosen.value, accountName, modelProvider.value, key, props.account?.id)
    if (saved) {
      apiKey.value = ''
      credentials.value = ''
      notify(`${saved.name} ${usesCredentials.value ? 'credentials' : 'API key'} saved`)
      emit('close')
    }
  }
  else {
    started.value = (await props.accounts.add(chosen.value, accountName, grok.value ? grokBuild : null))?.accountId
  }
}

async function copyCode() {
  const value = flow.value?.code
  if (!value)
    return
  try {
    // Called directly from the click, without delaying the link's navigation.
    await navigator.clipboard.writeText(value)
    copied.value = true
    copyError.value = ''
  }
  catch {
    copied.value = false
    copyError.value = 'Couldn’t copy automatically. Select the code and copy it manually.'
  }
}

async function submit() {
  if (!code.value.trim())
    return
  // A code that did not reach the installation can be sent again.
  if (!await props.accounts.submitCode(code.value.trim()))
    return
  code.value = ''
  submitted.value = true
}

// Each step takes the controls of the previous one along: the window, which bears its title, holds the keyboard.
const content = ref<HTMLElement>()
const step = computed(() => {
  if (!flow.value)
    return 'choose'
  if (flow.value.state === 'failed')
    return 'failed'
  return submitted.value || flow.value.phase === 'verifying' ? 'verify' : 'follow'
})
watch(step, () => {
  if (focusIsUnclaimed(document) || document.activeElement?.matches(':disabled'))
    focusAndReveal(content.value)
}, { flush: 'post' })

async function close() {
  // Leaving before the account is verified cancels the sign-in; an account that never
  // connected is removed.
  if (flow.value) {
    // A sign-in that still waits keeps its window, with the reason.
    if (!await props.accounts.cancel())
      return
  }

  emit('close')
}
</script>

<template>
  <Modal :title="title" sheet @close="close">
    <section
      ref="content"
      tabindex="-1"
      class="grid gap-5 p-6 outline-none phone:px-5"
      :aria-label="title"
    >
      <UiAlert v-if="accounts.error.value">
        {{ accounts.error.value }}
      </UiAlert>

      <form v-if="!flow" class="grid gap-5" @submit.prevent="add">
        <div
          v-if="!account"
          class="grid grid-cols-2 gap-2.5"
          role="radiogroup"
          aria-label="Coding agent"
        >
          <button
            v-for="item in cards"
            :key="item.engine?.id ?? item.key"
            type="button"
            role="radio"
            :aria-checked="chosen === item.key && direct?.id === item.engine?.id"
            :disabled="busy || item.disabled"
            class="disabled:opacity-60 flex items-center gap-3 phone:flex-col phone:gap-1.5 phone:text-center rounded-2xl border px-3 py-3 text-left transition-[border-color,background,box-shadow] focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-accent"
            :class="chosen === item.key && direct?.id === item.engine?.id ? brands[item.key].chosen : 'border-line hover:bg-hover/40'"
            @click="choose(item.key, item.engine?.id)"
          >
            <ProviderMark :provider="item.key" :engine="item.engine" :size="32" />
            <span class="min-w-0">
              <span class="block text-sm leading-tight font-semibold wrap-anywhere">{{ item.label }}</span>
              <span class="text-2xs text-muted">{{ item.subscription }}</span>
            </span>
          </button>
        </div>
        <UiAlert v-if="catalogError">
          Could not load the ACP catalog. {{ catalogError }}
          <UiButton type="button" size="small" @click="loadCatalog">
            Retry
          </UiButton>
        </UiAlert>
        <label class="gap-1.5 text-sm text-ink">
          {{ acp && !direct ? 'Instance name' : 'Name' }}
          <input
            v-model="name"
            maxlength="100"
            autocomplete="off"
            placeholder="e.g. Work"
            :required="acp"
            :disabled="busy || !!account"
          >
        </label>
        <template v-if="offersChoice">
          <UiAlert v-if="providerError">
            {{ providerError }}
          </UiAlert>
          <div class="grid gap-2" role="radiogroup" aria-label="Connection">
            <button
              v-for="item in choices"
              :key="item.id"
              type="button"
              role="radio"
              :aria-checked="modelProvider === item.id"
              class="flex flex-col rounded-xl border px-3.5 py-2.5 text-left transition-[border-color,background] focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-accent disabled:opacity-50"
              :class="modelProvider === item.id ? 'border-accent bg-soft' : 'border-line hover:bg-hover/40'"
              :disabled="busy || loadingProviders || (!!account && modelProvider !== item.id)"
              @click="modelProvider = item.id"
            >
              <span class="text-sm font-semibold">{{ item.name }}</span>
              <span class="text-2xs text-muted">{{ item.description }}</span>
            </button>
          </div>
        </template>
        <template v-if="usesCredentials">
          <div class="relative min-w-0">
            <label class="gap-1.5 text-sm text-ink">
              Credentials JSON
              <textarea
                v-model="credentials"
                rows="5"
                spellcheck="false"
                autocomplete="off"
                required
                class="font-mono text-xs"
                placeholder="Paste a service-account or authorized-user JSON file"
                :disabled="busy || loadingProviders"
                @input="editCredentials"
              />
            </label>
            <UiHelp corner about="Credentials JSON" :text="credentialsHelp" />
          </div>
          <label class="gap-1.5 text-sm text-ink">
            Or choose the file
            <input
              type="file"
              accept="application/json,.json"
              :disabled="busy || loadingProviders"
              @change="readCredentials"
            >
          </label>
          <div class="grid grid-cols-2 gap-3 phone:grid-cols-1">
            <label class="gap-1.5 text-sm text-ink">
              Project
              <input
                v-model="project"
                maxlength="100"
                autocomplete="off"
                spellcheck="false"
                :placeholder="detectedProject || 'Project ID'"
                :disabled="busy || loadingProviders"
                @input="credentialsError = ''"
              >
            </label>
            <label class="gap-1.5 text-sm text-ink">
              Region
              <input
                v-model="location"
                maxlength="100"
                autocomplete="off"
                spellcheck="false"
                placeholder="global"
                :disabled="busy || loadingProviders"
              >
            </label>
          </div>
          <p v-if="credentialsError" role="alert" class="text-sm text-danger">
            {{ credentialsError }}
          </p>
          <p class="text-xs text-muted">
            Encrypted, for Antigravity only.
          </p>
        </template>
        <template v-else-if="usesKey || acp">
          <UiAlert v-if="providerError && !offersChoice">
            {{ providerError }}
          </UiAlert>
          <fieldset v-if="acp" class="grid min-w-0 gap-2">
            <legend v-if="!direct && !account" class="mb-1.5 text-sm font-semibold">
              ACP catalog
            </legend>
            <input
              v-if="!account && !direct"
              v-model="search"
              type="search"
              aria-label="Search ACP catalog"
              placeholder="Search by engine, publisher or version"
              autocomplete="off"
              :disabled="busy || loadingCatalog"
              @keydown.enter.prevent
            >
            <p v-if="loadingCatalog" class="text-xs text-muted" role="status">
              Loading catalog…
            </p>
            <p v-else-if="!catalogError && !profiles.length" class="text-xs text-muted" role="status">
              {{ account ? 'The saved profile is unavailable. Restore the same version to replace its key.' : search.trim() ? 'No matching profiles.' : 'No other ACP engines are approved on this installation.' }}
            </p>
            <div v-else-if="!account && !direct" class="grid max-h-60 gap-2 overflow-auto">
              <label
                v-for="item in profiles"
                :key="item.id"
                class="grid! grid-cols-[auto_1fr] items-start gap-2! rounded-xl border p-3 text-xs! text-ink!"
                :class="profile?.id === item.id ? 'border-accent bg-soft' : 'border-line hover:bg-hover/40'"
              >
                <input
                  v-model="modelProvider"
                  type="radio"
                  name="acp-profile"
                  class="mt-0.5 size-4 w-4!"
                  :value="item.id"
                  :disabled="busy || !!account || qualificationOnly(item)"
                >
                <span class="wrap-anywhere">
                  <strong v-if="qualificationOnly(item)" class="block text-muted">Unavailable for connection</strong>
                  {{ profileName(item) }}
                </span>
              </label>
            </div>
            <template v-if="profile">
              <p class="text-xs text-muted">
                {{ grok ? 'Native or Firecracker on Linux x86-64 with YOLO access.' : 'Firecracker VM on Linux x86-64 with YOLO access only.' }}
              </p>
              <details :key="profile.id" class="min-w-0 text-xs text-muted">
                <summary class="cursor-pointer">
                  Technical details
                </summary>
                <p class="mt-2 wrap-anywhere">
                  {{ profile.name }}
                </p>
              </details>
            </template>
          </fieldset>
          <label v-else-if="!offersChoice" class="gap-1.5 text-sm text-ink">
            Model provider
            <select v-model="modelProvider" :disabled="busy || loadingProviders || !!account">
              <option v-for="item in keyProviders" :key="item.id" :value="item.id">{{ item.name }}</option>
            </select>
          </label>
          <p v-if="grok" class="text-sm text-muted">
            Sign in with a device code to use your Grok subscription. Your plan’s usage limits apply.
          </p>
          <div v-else class="relative min-w-0">
            <label class="gap-1.5 text-sm text-ink">
              API key
              <input
                v-model="apiKey"
                type="password"
                autocomplete="new-password"
                spellcheck="false"
                maxlength="8192"
                required
                placeholder="Paste your model-provider key"
                :disabled="busy || loadingProviders || (acp && !profile)"
              >
            </label>
            <UiHelp corner about="API key" :text="keyHelp" />
          </div>
          <p v-if="acp && !grok" class="text-xs text-muted">
            The selected engine receives this instance’s key during runs. Connect only an engine you trust.
          </p>
          <p v-else-if="!grok" class="text-xs text-muted">
            Encrypted, for this provider only. Your plan and balance with it still apply.
          </p>
        </template>
        <template v-else>
          <p v-if="signsInWithGoogle" class="text-xs text-muted">
            {{ antigravityTermsNotice }}
          </p>
          <div class="flex min-w-0 items-center gap-1 text-xs text-muted">
            <p>Your password stays with {{ providers[chosen].vendor }}.</p>
            <UiHelp :about="`signing in with ${providers[chosen].vendor}`" :text="`You sign in on ${providers[chosen].vendor}’s page. Your password stays there.`" />
          </div>
        </template>
        <UiButton type="submit" variant="primary" :disabled="!canSubmit">
          <template v-if="grok">
            Sign in to Grok
          </template>
          <template v-else-if="acp && !account">
            {{ busy ? 'Preparing instance…' : 'Prepare and connect instance' }}
          </template>
          <template v-else-if="usesCredentials">
            {{ account ? 'Replace credentials' : 'Save credentials' }}
          </template>
          <template v-else-if="usesKey">
            {{ account ? 'Replace API key' : 'Save API key' }}
          </template>
          <template v-else>
            Continue to sign-in<Icon :name="ArrowUpRight" :size="15" />
          </template>
        </UiButton>
      </form>

      <template v-else-if="flow.state === 'failed'">
        <p role="alert" class="text-sm text-danger">
          {{ flow.error || 'Sign-in did not finish.' }}
        </p>
        <div class="flex flex-wrap gap-2">
          <UiButton variant="primary" :disabled="busy" @click="accounts.reconnect(flow.accountId)">
            Try again
          </UiButton>
          <UiButton :disabled="busy" @click="close">
            Close
          </UiButton>
        </div>
      </template>

      <template v-else>
        <ol class="grid gap-1" aria-live="polite">
          <template v-if="flow.provider === 'codex' || flow.provider === 'acp'">
            <li class="flex gap-3">
              <span class="step-number" :class="flow.code ? 'done' : 'current'"><Icon v-if="flow.code" :name="Check" :size="14" /><Icon
                v-else
                :name="LoaderCircle"
                :size="14"
                class="animate-spin motion-reduce:animate-none"
              /></span>
              <p class="pt-1 text-sm font-semibold">
                {{ flow.code ? 'Code ready' : flow.provider === 'acp' ? 'Getting a secure code from Grok…' : 'Getting a secure code from Codex…' }}
              </p>
            </li>
            <li class="flex gap-3">
              <span class="step-number" :class="flow.code && flow.phase !== 'verifying' ? 'current' : flow.phase === 'verifying' ? 'done' : ''">2</span>
              <div class="min-w-0 flex-1 pt-1">
                <p class="text-sm font-semibold">
                  {{ flow.provider === 'acp' ? 'Confirm this code on xAI' : 'Enter this code on OpenAI' }}
                </p>
                <template v-if="flow.code && flow.phase !== 'verifying'">
                  <div class="mt-2.5 flex items-center justify-between gap-3 rounded-2xl border border-line bg-inset px-4 py-3">
                    <code aria-label="Verification code" class="min-w-0 select-all font-mono text-2xl font-bold tracking-widest break-all phone:text-xl">{{ flow.code }}</code>
                    <button
                      type="button"
                      class="grid size-8 shrink-0 place-items-center rounded-lg text-muted hover:bg-hover hover:text-ink phone:size-11"
                      :aria-label="copied ? 'Code copied' : 'Copy verification code'"
                      @click="copyCode"
                    >
                      <Icon :name="copied ? Check : Copy" :size="16" />
                    </button>
                  </div>
                  <p v-if="copyError" role="alert" class="mt-2 text-sm text-warning">
                    {{ copyError }}
                  </p>
                  <a
                    v-if="flow.url"
                    :href="flow.url"
                    target="_blank"
                    rel="noopener noreferrer"
                    class="mt-3 w-full"
                    :class="[buttonBase, buttonVariants.primary, buttonSizes.default]"
                    @click="copyCode"
                  >Copy code &amp; open sign-in<Icon :name="ArrowUpRight" :size="15" /></a>
                </template>
              </div>
            </li>
          </template>
          <template v-else>
            <li class="flex gap-3">
              <span class="step-number" :class="flow.url ? 'done' : 'current'"><Icon v-if="flow.url" :name="Check" :size="14" /><Icon
                v-else
                :name="LoaderCircle"
                :size="14"
                class="animate-spin motion-reduce:animate-none"
              /></span>
              <div class="min-w-0 flex-1 pt-1">
                <p class="text-sm font-semibold">
                  {{ flow.url ? `Sign in on ${codeVendor.page}’s page` : 'Preparing your secure sign-in link…' }}
                </p>
                <a
                  v-if="flow.url && flow.phase !== 'verifying'"
                  :href="flow.url"
                  target="_blank"
                  rel="noopener noreferrer"
                  class="mt-2.5"
                  :class="[buttonBase, buttonVariants.default, buttonSizes.small]"
                >Open {{ codeVendor.name }} sign-in<Icon :name="ArrowUpRight" :size="14" /></a>
              </div>
            </li>
            <li class="flex gap-3">
              <span class="step-number" :class="flow.acceptsCode ? 'current' : flow.phase === 'verifying' ? 'done' : ''">2</span>
              <form class="min-w-0 flex-1 pt-1" @submit.prevent="submit">
                <label class="grid gap-2 text-sm font-semibold">
                  Paste the code {{ codeVendor.page }} shows
                  <input
                    v-model="code"
                    type="password"
                    autocomplete="off"
                    spellcheck="false"
                    placeholder="Authorization code"
                    :disabled="busy || !flow.acceptsCode || submitted"
                    :aria-label="`${codeVendor.name} authorization code`"
                  >
                </label>
                <UiButton
                  v-if="flow.acceptsCode && !submitted"
                  type="submit"
                  variant="primary"
                  class="mt-3 w-full"
                  :disabled="busy || !code.trim()"
                >
                  Finish sign-in
                </UiButton>
              </form>
            </li>
          </template>
          <li class="flex gap-3">
            <span class="step-number" :class="flow.phase === 'verifying' || submitted ? 'current' : ''">3</span>
            <p class="flex items-center gap-2 pt-1 text-sm" :class="flow.phase === 'verifying' || submitted ? 'font-semibold' : 'text-muted'">
              <Icon
                v-if="flow.phase === 'verifying' || submitted"
                :name="LoaderCircle"
                :size="14"
                class="animate-spin motion-reduce:animate-none"
              />
              {{ flow.phase === 'verifying' || submitted ? 'Verifying your account…' : 'Approve access — this window finishes on its own' }}
            </p>
          </li>
        </ol>
        <UiButton size="small" :disabled="busy || flow.phase === 'verifying'" @click="close">
          Cancel sign-in
        </UiButton>
      </template>
    </section>
  </Modal>
</template>

<style scoped>
.step-number {
  display: grid;
  place-items: center;
  width: 26px;
  height: 26px;
  flex-shrink: 0;
  border-radius: 50%;
  font: 700 12px var(--font-heading);
  background: var(--color-hover);
  color: var(--color-muted);
}
.step-number.current {
  background: var(--color-accent);
  color: var(--color-on-brand);
}
.step-number.done {
  background: var(--color-soft);
  color: var(--color-accent);
}
</style>
