<script setup lang="ts">
import type { ConversationGroup } from '../../../../packages/contracts/generated/typescript/ConversationGroup'
import type { OrganizationAction } from '../../../../packages/contracts/generated/typescript/OrganizationAction'
import type { SearchChatsInput } from '../../../../packages/contracts/generated/typescript/SearchChatsInput'
import type { SearchSource } from '../../../../packages/contracts/generated/typescript/SearchSource'
import type { Fil } from '../signal'
import {
  computed,
  onBeforeUnmount,
  onMounted,
  ref,
  shallowRef,
} from 'vue'
import { organizeChats } from '../../../../packages/contracts/generated/organizeChats'
import { analytics } from '../analytics'
import { api, state } from '../api'
import { filteredConversations, projectChoices } from '../conversation-organizer'
import { filViews } from '../signal'
import ConversationMatches from './ConversationMatches.vue'
import ConversationQueue from './ConversationQueue.vue'
import Modal from './Modal.vue'
import UiButton from './UiButton.vue'

const props = defineProps<{ initial: { query: string, projectId?: string }, fil: Fil }>()
const emit = defineEmits<{ close: [], join: [to: string] }>()
const input = ref<HTMLInputElement>()
const query = ref(props.initial.query)
const projectId = ref(props.initial.projectId ?? '')
const agentId = ref('')
const source = ref<SearchSource | ''>('')
const groupId = ref('')
const groups = shallowRef<ConversationGroup[]>([])
const group = computed(() => groups.value.find(group => group.id === groupId.value))
const editing = ref<'create' | 'rename' | 'delete'>()
const name = ref('')
const saving = ref(false)
const processing = ref(false)
const busy = computed(() => saving.value || processing.value)
const error = ref('')
const maxGroupNameLength = 80
const nameTooLong = computed(() => name.value.length > maxGroupNameLength * 2 || [...name.value].length > maxGroupNameLength)
const canSave = computed(() => !busy.value && (editing.value === 'delete' || (!nameTooLong.value && name.value.trim().length > 0)))
const all = computed(() => filViews(props.fil).all)
const projects = computed(() => projectChoices(state.projects, all.value))
const agents = computed(() => new Map(all.value.map(item => [item.agentKey, item.agent])))
const items = computed(() => groupId.value && !group.value
  ? []
  : filteredConversations(all.value, projectId.value, agentId.value, group.value))
const criteria = computed<SearchChatsInput>(() => ({
  query: query.value.trim(),
  projectId: projectId.value || undefined,
  groupId: groupId.value || undefined,
  agentId: agentId.value || undefined,
  source: source.value || undefined,
}))
const filters = computed(() => JSON.stringify([projectId.value, agentId.value, groupId.value]))
let request: AbortController | undefined
let timer: number | undefined

function edit(kind: typeof editing.value) {
  editing.value = kind
  name.value = kind === 'rename' ? group.value?.name ?? '' : ''
}

function resetGroupSelection(message = '') {
  if (editing.value !== 'create')
    edit(undefined)
  error.value = message
}

async function changeGroup(action: OrganizationAction) {
  if (saving.value || (action.kind === 'list' && request))
    return false

  request?.abort()
  request = new AbortController()
  const { signal } = request
  const listing = action.kind === 'list'
  saving.value = !listing
  if (!listing)
    error.value = ''
  try {
    const result = await organizeChats((path, options) => api(path, { ...options, signal }), { action })
    if (signal.aborted)
      return false
    groups.value = result.groups
    if (!listing) {
      analytics.track('conversation_group_changed', { action: action.kind })
      if (editing.value === action.kind)
        edit(undefined)
      if (action.kind === 'delete')
        groupId.value = ''
    }

    if (groupId.value && !group.value)
      resetGroupSelection('This group no longer exists. Choose another group.')

    return true
  }
  catch (problem) {
    if (!signal.aborted)
      error.value = (problem as Error).message || 'Groups unavailable. Try again.'
    return false
  }
  finally {
    if (!signal.aborted) {
      request = undefined
      saving.value = false
    }
  }
}

function save() {
  if (!canSave.value)
    return

  if (editing.value === 'create')
    void changeGroup({ kind: 'create', name: name.value.trim() })
  else if (editing.value === 'rename' && group.value)
    void changeGroup({ kind: 'rename', groupId: group.value.id, name: name.value.trim() })
  else if (editing.value === 'delete' && group.value)
    void changeGroup({ kind: 'delete', groupId: group.value.id })
}

function reload() {
  if (!document.hidden && !busy.value)
    void changeGroup({ kind: 'list' })
}

onMounted(() => {
  reload()
  window.addEventListener('focus', reload)
  timer = window.setInterval(reload, 30000)
})
onBeforeUnmount(() => {
  request?.abort()
  window.removeEventListener('focus', reload)
  window.clearInterval(timer)
})
</script>

<template>
  <Modal
    title="Search and organize"
    wide
    :initial-focus="() => input"
    @close="!busy && emit('close')"
  >
    <div class="grid min-w-0 grid-cols-1 gap-3 p-5 phone:px-3">
      <p v-if="busy" role="status" class="text-sm text-muted">
        Saving changes. You can close this dialog when they finish.
      </p>
      <label>Search conversations
        <input
          ref="input"
          v-model="query"
          type="search"
          placeholder="Titles, messages and plans"
          autocomplete="off"
          :disabled="busy"
        >
        <small>Use quotes for a phrase. Case doesn’t matter, accents do. Clear the search to work through the queue.</small>
      </label>
      <div class="grid grid-cols-2 gap-2">
        <select v-model="projectId" aria-label="Filter by project" :disabled="busy">
          <option value="">
            All projects
          </option>
          <option v-for="[id, project] in projects" :key="id" :value="id">
            {{ project }}
          </option>
        </select>
        <select v-model="agentId" aria-label="Filter by agent" :disabled="busy">
          <option value="">
            All agents
          </option>
          <option v-for="[id, agent] in agents" :key="id" :value="id">
            {{ agent }}
          </option>
        </select>
        <select
          v-model="groupId"
          aria-label="Filter by group"
          :disabled="busy"
          @change="resetGroupSelection()"
        >
          <option value="">
            All groups
          </option>
          <option v-for="entry in groups" :key="entry.id" :value="entry.id">
            {{ entry.name }}
          </option>
        </select>
        <select
          v-if="criteria.query"
          v-model="source"
          aria-label="Search in"
          :disabled="busy"
        >
          <option value="">
            All sources
          </option>
          <option value="title">
            Titles
          </option>
          <option value="user">
            User messages
          </option>
          <option value="agent">
            Replies
          </option>
          <option value="plan">
            Plans
          </option>
        </select>
        <UiButton
          v-else-if="!editing"
          size="small"
          :disabled="busy"
          @click="edit('create')"
        >
          New group
        </UiButton>
      </div>
      <div v-if="group && !editing && !criteria.query" class="flex flex-wrap items-center gap-2">
        <strong class="mr-auto min-w-0 truncate text-sm">{{ group.name }}</strong>
        <UiButton size="small" :disabled="busy" @click="edit('rename')">
          Rename group
        </UiButton>
        <UiButton size="small" :disabled="busy" @click="edit('delete')">
          Delete group
        </UiButton>
      </div>
      <form v-if="editing" class="grid gap-2 rounded-xl bg-soft p-3" @submit.prevent="save">
        <p v-if="editing === 'delete'" class="text-sm wrap-anywhere">
          Delete “{{ group?.name }}” from your account? Its conversations stay in the Fil.
        </p>
        <label v-else>
          Group name
          <input
            v-model="name"
            required
            :aria-invalid="nameTooLong"
            :disabled="busy"
          >
          <small v-if="nameTooLong" role="alert">Use at most {{ maxGroupNameLength }} characters.</small>
          <small v-else>Only you see your groups. Select conversations in the queue to add them to a group.</small>
        </label>
        <div class="flex justify-end gap-2">
          <UiButton size="small" :disabled="busy" @click="edit(undefined)">
            Cancel
          </UiButton>
          <UiButton
            size="small"
            type="submit"
            :variant="editing === 'delete' ? 'danger' : 'primary'"
            :disabled="!canSave"
          >
            {{ editing === 'create' ? 'Create group' : editing === 'delete' ? 'Confirm deletion' : 'Save name' }}
          </UiButton>
        </div>
      </form>
      <p v-if="error" role="alert" class="text-sm text-danger">
        {{ error }}
        <UiButton size="small" :disabled="busy" @click="error = ''; reload()">
          Reload groups
        </UiButton>
      </p>
      <ConversationMatches
        v-if="criteria.query"
        :criteria="criteria"
        :members="group?.chatIds"
        :items="items"
        @join="emit('join', $event)"
      />
      <ConversationQueue
        v-else
        :key="filters"
        :inert="saving"
        :items="items"
        :groups="groups"
        :group-id="groupId"
        :change-group="changeGroup"
        @busy="processing = $event"
        @join="emit('join', $event)"
      />
    </div>
  </Modal>
</template>
