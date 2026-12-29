<script setup lang="ts">
import type { CheckedReference, ReferenceCatalog, SavedReference } from '../secret-references'
import { onBeforeUnmount, ref } from 'vue'
import { analytics } from '../analytics'
import { guardChatInput } from '../guard-chat-input'
import { references } from '../secret-references'
import Modal from './Modal.vue'
import SecretReferencePicker from './SecretReferencePicker.vue'
import UiAlert from './UiAlert.vue'
import UiButton from './UiButton.vue'

const props = defineProps<{ agentId: string, disabled: boolean }>()
const open = ref(false)
const busy = ref(false)
const error = ref('')
const catalog = ref<ReferenceCatalog>()
const editor = ref<{ name: string, current?: SavedReference, remove: boolean }>()
const selected = ref<CheckedReference>()
const controller = new AbortController()
onBeforeUnmount(() => controller.abort())

async function refresh() {
  open.value = true
  busy.value = true
  error.value = ''
  editor.value = undefined
  catalog.value = undefined
  try {
    catalog.value = await references<ReferenceCatalog>(props.agentId, { action: 'list' }, controller.signal)
  }
  catch {
    error.value = 'Could not load this agent’s references. Try again.'
  }
  finally {
    busy.value = false
  }
}

function edit(current?: SavedReference, action: 'edit' | 'duplicate' | 'delete' = 'edit') {
  error.value = ''
  selected.value = undefined
  editor.value = {
    name: action === 'duplicate' ? `${current?.name} copy` : current?.name ?? '',
    current: action === 'duplicate' ? undefined : current,
    remove: action === 'delete',
  }
}

async function submit() {
  if (!editor.value || busy.value || props.disabled)
    return
  const { current, remove, name } = editor.value
  busy.value = true
  error.value = ''
  try {
    if (remove && current) {
      await references(props.agentId, { action: 'delete', profileId: current.profileId, revision: current.revision }, controller.signal)
    }
    else if (selected.value && name.trim()) {
      await references(props.agentId, {
        action: 'save',
        profileId: current?.profileId,
        revision: current?.revision,
        name: name.trim(),
        ...selected.value,
      }, controller.signal)
      analytics.track('secret_reference_saved', { updated: !!current })
    }

    await refresh()
  }
  catch {
    error.value = 'Could not confirm the change. Reload the list to check access, dependencies and the current revision.'
  }
  finally {
    busy.value = false
  }
}
</script>

<template>
  <section class="grid min-w-0 gap-2 rounded-xl border border-line bg-surface px-5 py-4 phone:px-4">
    <h3 class="text-sm! font-semibold">
      Private browser fills
    </h3>
    <p class="text-xs text-muted">
      Save 1Password field references for this agent using its saved grants. You approve each fill separately.
      A granted account also lets the agent read secrets directly.
    </p>
    <div>
      <UiButton size="small" :disabled="disabled" @click="refresh">
        Manage references
      </UiButton>
    </div>
  </section>
  <Modal v-if="open" title="Private browser fills" @close="open = false">
    <div class="grid min-w-0 gap-4 p-5 text-sm">
      <UiAlert v-if="error">
        {{ error }}
      </UiAlert>
      <UiButton v-if="error" :disabled="busy" @click="refresh">
        Reload references
      </UiButton>
      <template v-if="editor && catalog">
        <h3 class="wrap-anywhere">
          {{ editor.remove ? `Remove ${editor.name}?` : editor.current ? 'Edit reference' : 'New reference' }}
        </h3>
        <fieldset v-if="!editor.remove" :disabled="busy" class="grid min-w-0 gap-3">
          <label>Reference name
            <input
              v-model="editor.name"
              autocomplete="off"
              maxlength="80"
              @paste.capture="guardChatInput"
              @input.capture="guardChatInput"
            >
          </label>
          <SecretReferencePicker
            v-model="selected"
            :agent-id="agentId"
            :accounts="catalog.accounts"
            :initial="editor.current"
          />
        </fieldset>
        <p v-else>
          Only this Cairn reference will be removed. The 1Password item stays in its vault.
        </p>
        <div v-if="editor.current?.dependencies.length" class="rounded-xl bg-warning-surface p-3">
          <p>Saving this change revokes these approved fill requests:</p>
          <ul class="text-xs wrap-anywhere">
            <li v-for="{ chatId, requestId } in editor.current.dependencies" :key="`${chatId}:${requestId}`">
              Conversation {{ chatId }} · Request {{ requestId }}
            </li>
          </ul>
        </div>
        <div class="flex flex-wrap gap-2">
          <UiButton :disabled="busy" @click="editor = undefined; error = ''">
            Cancel
          </UiButton>
          <UiButton
            :variant="editor.remove ? 'danger' : 'primary'"
            :disabled="disabled || busy || (!editor.remove && (!selected || !editor.name.trim()))"
            @click="submit"
          >
            {{ editor.remove ? 'Remove reference' : 'Save reference' }}
          </UiButton>
        </div>
      </template>
      <template v-else-if="catalog">
        <p class="text-muted">
          Changes apply immediately to this agent, independently of any unsaved permission changes.
        </p>
        <article v-for="profile in catalog.profiles" :key="profile.profileId" class="grid min-w-0 gap-2 border-b border-line pb-3">
          <strong class="wrap-anywhere">{{ profile.name }}</strong>
          <p class="text-xs wrap-anywhere text-muted">
            {{ catalog.accounts.find(account => account.id === profile.accountId)?.name ?? 'Account unavailable' }} · {{ profile.reference }}
          </p>
          <div class="flex flex-wrap gap-2">
            <UiButton size="small" @click="edit(profile)">
              Edit
            </UiButton>
            <UiButton size="small" @click="edit(profile, 'duplicate')">
              Duplicate
            </UiButton>
            <UiButton size="small" variant="danger-outline" @click="edit(profile, 'delete')">
              Remove
            </UiButton>
          </div>
        </article>
        <UiButton @click="edit()">
          New reference
        </UiButton>
      </template>
      <p v-else-if="busy" role="status">
        Loading references…
      </p>
    </div>
  </Modal>
</template>
