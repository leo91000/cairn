<script setup lang="ts">
import type {
  CheckedReference,
  FieldReference,
  ReferenceCatalog,
  ReferenceOption,
} from '../secret-references'
import {
  computed,
  onBeforeUnmount,
  ref,
  watch,
} from 'vue'
import { analytics } from '../analytics'
import { guardChatInput } from '../guard-chat-input'
import { references, validFieldReference } from '../secret-references'
import UiAlert from './UiAlert.vue'
import UiButton from './UiButton.vue'

const props = defineProps<{
  agentId: string
  accounts: ReferenceCatalog['accounts']
  initial?: FieldReference
  fixed?: boolean
}>()

// Only the checked selection reaches the approval or save action.
const checked = defineModel<CheckedReference>()
const accountId = ref(props.initial?.accountId ?? '')
const vault = ref('')
const item = ref('')
const reference = ref(props.initial?.reference ?? '')
const canCheck = computed(() => props.accounts.some(account => account.id === accountId.value) && validFieldReference(reference.value))
const vaults = ref<ReferenceOption[]>([])
const items = ref<ReferenceOption[]>([])
const fields = ref<ReferenceOption[]>([])
const loading = ref(false)
const error = ref('')
let operation: AbortController | undefined

function reset() {
  operation?.abort()
  error.value = ''
  loading.value = false
  checked.value = undefined
}

onBeforeUnmount(() => operation?.abort())

async function load(level: 'vault' | 'item' | 'field') {
  const target = level === 'vault' ? vaults : level === 'item' ? items : fields
  reset()
  target.value = []
  if (!accountId.value || (level !== 'vault' && !vault.value) || (level === 'field' && !item.value))
    return
  const controller = new AbortController()
  operation = controller
  loading.value = true
  try {
    const result = await references<{ items: ReferenceOption[] }>(props.agentId, {
      action: 'browse',
      accountId: accountId.value,
      vault: vault.value || undefined,
      item: item.value || undefined,
    }, controller.signal)
    if (!controller.signal.aborted)
      target.value = result.items
  }
  catch {
    if (!controller.signal.aborted)
      error.value = 'Browsing unavailable. Enter a field reference or check the saved grant.'
  }
  finally {
    if (!controller.signal.aborted)
      loading.value = false
  }
}

function browse() {
  void load(item.value ? 'field' : vault.value ? 'item' : 'vault')
}

watch(accountId, () => {
  vault.value = ''
  items.value = []
  reference.value = ''
  browse()
}, { flush: 'sync' })
watch(vault, () => {
  item.value = ''
  fields.value = []
  reference.value = ''
  void load('item')
}, { flush: 'sync' })
watch(item, () => {
  reference.value = ''
  void load('field')
}, { flush: 'sync' })
watch(reference, reset, { flush: 'sync' })

async function validate() {
  reset()
  if (!canCheck.value)
    return
  const controller = new AbortController()
  operation = controller
  const selected = { accountId: accountId.value, reference: reference.value }
  loading.value = true
  try {
    const { valid, verification } = await references<{ valid: boolean, verification: string }>(props.agentId, { action: 'validate', ...selected }, controller.signal)
    if (!controller.signal.aborted) {
      if (valid !== true || typeof verification !== 'string' || !verification)
        throw new Error()
      checked.value = { ...selected, verification }
      analytics.track('secret_reference_checked', { success: true })
    }
  }
  catch {
    if (!controller.signal.aborted) {
      error.value = 'Reference unavailable. Check access or select a different field.'
      analytics.track('secret_reference_checked', { success: false })
    }
  }
  finally {
    if (!controller.signal.aborted)
      loading.value = false
  }
}
</script>

<template>
  <div class="grid min-w-0 gap-3">
    <p v-if="!accounts.length" class="text-sm text-muted">
      This agent has no available 1Password accounts. Review its saved access in Secrets &amp; plugins.
    </p>
    <template v-else>
      <label>1Password account
        <select v-model="accountId" :disabled="fixed">
          <option value="">Choose account</option>
          <option v-for="account in accounts" :key="account.id" :value="account.id">{{ account.name }}</option>
        </select>
      </label>
      <label v-if="vaults.length">Vault
        <select v-model="vault">
          <option value="">Choose vault</option>
          <option v-for="entry in vaults" :key="entry.id" :value="entry.id">{{ entry.name }}</option>
        </select>
      </label>
      <label v-if="items.length">Item
        <select v-model="item">
          <option value="">Choose item</option>
          <option v-for="entry in items" :key="entry.id" :value="entry.id">{{ entry.name }}</option>
        </select>
      </label>
      <label v-if="fields.length">Field
        <select v-model="reference">
          <option value="">Choose field</option>
          <option
            v-for="field in fields"
            :key="field.id"
            :disabled="!field.reference"
            :value="field.reference"
          >{{ field.name }}</option>
        </select>
      </label>
      <code v-if="fixed" class="text-xs wrap-anywhere">{{ reference }}</code>
      <label v-else-if="accountId">1Password field reference
        <input
          v-model="reference"
          autocomplete="off"
          autocapitalize="off"
          :spellcheck="false"
          maxlength="2000"
          placeholder="op://vault/item/field"
          @paste.capture="guardChatInput"
          @input.capture="guardChatInput"
        >
        <span class="text-xs text-muted">Enter an op:// reference only. Never paste the value itself.</span>
      </label>
      <p v-if="reference && !canCheck" role="status" class="text-xs text-danger">
        Choose a granted account and an op://vault/item/field reference. Add ?attribute=otp for a current code.
      </p>
      <UiAlert v-if="error">
        {{ error }}
      </UiAlert>
      <p v-if="loading" role="status" class="text-sm text-muted">
        Checking 1Password…
      </p>
      <p v-else-if="checked" role="status" class="text-sm text-accent">
        Reference verified
      </p>
      <p v-else-if="accountId && !reference && !error && !(item ? fields : vault ? items : vaults).length" class="text-sm text-muted">
        No entries available.
      </p>
      <div class="flex flex-wrap gap-2">
        <UiButton
          v-if="reference"
          size="small"
          :disabled="loading || !canCheck"
          @click="validate"
        >
          Verify reference
        </UiButton>
        <UiButton
          v-if="!fixed && accountId && (!vaults.length || error)"
          size="small"
          :disabled="loading"
          @click="browse"
        >
          Browse 1Password
        </UiButton>
      </div>
    </template>
  </div>
</template>
