<script setup lang="ts">
import type { GrantDraft } from '../plugin-grants'
import type { PluginConnection, PluginEntry } from '../plugins'
import { computed, ref } from 'vue'
import { grantablePackages, instanceState } from '../agent-access'
import {
  ArrowUpRight,
  Search,
  TriangleAlert,
  X,
} from '../icons'
import { chooseCredentialSupplier, removeGrant } from '../plugin-grants'
import AccessChip from './AccessChip.vue'
import Icon from './Icon.vue'
import PluginGrantEditor from './PluginGrantEditor.vue'
import UiButton from './UiButton.vue'
import UiHelp from './UiHelp.vue'
import UiSwitch from './UiSwitch.vue'

// Plugin instances whose package gives agents something, grouped by package, and the
// delegations (e.g. a Discord bot) that answer as this agent, which are set on the instance.
const props = defineProps<{
  agentId: string | null
  packages: PluginEntry[]
  connections: PluginConnection[]
  // Delegations currently stopped until their new access is reapproved.
  suspended: string[]
  disabled: boolean
}>()
// Granted plugin instance ids.
const grants = defineModel<GrantDraft>('grants', { required: true })
const plugins = computed(() => grants.value.grants.map(item => item.instanceId))
const editorRevisions = ref<Record<string, number>>({})
const query = ref('')
const grantable = computed(() => grantablePackages(props.packages))
const instances = computed(() => props.connections.filter(connection => grantable.value.some(entry => entry.id === connection.pluginId)))
const searchable = computed(() => instances.value.length >= 8)
const groups = computed(() => {
  const words = query.value.trim().toLowerCase()
  return grantable.value
    .map(entry => ({
      entry,
      instances: instances.value.filter(connection => connection.pluginId === entry.id
        && (!words || `${connection.name} ${entry.manifest?.name}`.toLowerCase().includes(words))),
    }))
    .filter(group => group.instances.length || !words)
})
const delegations = computed(() => props.agentId ? props.connections.filter(connection => connection.agentId === props.agentId) : [])
const missing = computed(() => plugins.value.filter(id => !props.connections.some(connection => connection.id === id)))
// Held grants on instances whose package is invalid, awaits review or no longer gives agents access.
const unusable = computed(() => props.connections.filter(connection => plugins.value.includes(connection.id) && !grantable.value.some(entry => entry.id === connection.pluginId)))

function packageName(pluginId: string) {
  return props.packages.find(entry => entry.id === pluginId)?.manifest?.name ?? pluginId
}

function remove(id: string) {
  grants.value = removeGrant(grants.value, id)
}

function toggleAccess(id: string, on: boolean) {
  editorRevisions.value = {
    ...editorRevisions.value,
    [id]: (editorRevisions.value[id] ?? 0) + 1,
  }
  grants.value = on
    ? {
        ...grants.value,
        grants: [
          ...grants.value.grants.filter(item => item.instanceId !== id),
          { instanceId: id, access: { type: 'full' } },
        ],
      }
    : removeGrant(grants.value, id)
}

function update(next: GrantDraft, pluginId: string, instanceId: string) {
  if (next.runCredentialInstances.includes(instanceId) && !grants.value.runCredentialInstances.includes(instanceId)) {
    next = chooseCredentialSupplier(next, props.connections.filter(connection => connection.pluginId === pluginId).map(connection => connection.id), instanceId)
  }

  grants.value = next
}

function supplierName(pluginId: string) {
  return props.connections.find(connection => connection.pluginId === pluginId && grants.value.runCredentialInstances.includes(connection.id))?.name ?? ''
}

function groupHelp(entry: PluginEntry) {
  return entry.id === 'onepassword'
    ? 'No access by default, including Main.\n\nWith a granted account the agent can list vaults, items and field names, and read a value with “cairn plugin onepassword read”. It can create items and change fields only with accounts whose owner allowed writing; it never deletes items. What the account can see and write is set in 1Password; create another service account for different rights. Removing access blocks the next reads and writes immediately; secrets already read cannot be recalled.'
    : 'Agents with access receive the commands, tools and instructions of the instance.'
}

// What access gives stays written.
function groupAccess(entry: PluginEntry) {
  return entry.id === 'onepassword'
    ? 'With access, the agent reads the secrets of the account, and writes them where the account allows it. No access by default, including Main. Secrets already read cannot be recalled.'
    : entry.manifest?.agentAccess?.description
}
</script>

<template>
  <fieldset
    :disabled="disabled"
    :inert="disabled"
    :aria-busy="disabled"
    class="grid min-w-0 gap-5 border-0 p-0 m-0"
  >
    <legend class="sr-only">
      Agent plugin permissions
    </legend>
    <label v-if="searchable" class="search-field flex min-w-0 flex-row items-center gap-[7px] rounded-[7px] border border-line bg-raised px-2.5 py-0 text-subtle"><Icon :name="Search" :size="16" /><input
      v-model="query"
      type="search"
      placeholder="Search an account or a plugin"
      aria-label="Search plugin instances"
    ></label>

    <section
      v-for="{ entry, instances: rows } in groups"
      :key="entry.id"
      class="min-w-0 overflow-hidden rounded-xl border border-line bg-surface"
      :aria-label="entry.id === 'onepassword' ? '1Password · service accounts' : entry.manifest?.name"
    >
      <header class="border-b border-line px-5 py-3 phone:px-4">
        <div class="flex items-center gap-1">
          <h3 class="text-sm! font-semibold">
            {{ entry.id === 'onepassword' ? '1Password · service accounts' : entry.manifest?.name }}
          </h3>
          <UiHelp :about="entry.id === 'onepassword' ? '1Password · service accounts' : entry.manifest?.name ?? entry.id" :text="groupHelp(entry)" />
        </div>
        <p v-if="groupAccess(entry)" class="text-xs text-muted">
          {{ groupAccess(entry) }}
        </p>
      </header>
      <ul v-if="rows.length" class="divide-y divide-line">
        <li v-for="connection in rows" :key="connection.id" class="flex min-w-0 flex-wrap items-center gap-3 px-5 py-3 phone:px-4">
          <UiSwitch :model-value="plugins.includes(connection.id)" :label="`Access to ${packageName(connection.pluginId)} ${connection.name}`" @update:model-value="toggleAccess(connection.id, $event)" />
          <div class="min-w-0 flex-1">
            <p class="flex flex-wrap items-center gap-2 text-sm">
              <span class="min-w-0 truncate font-semibold">{{ connection.name }}</span>
              <AccessChip v-if="!plugins.includes(connection.id)" tone="none">
                Not granted
              </AccessChip>
              <AccessChip v-else :tone="instanceState(connection).tone">
                {{ instanceState(connection).label }}
              </AccessChip>
            </p>
            <p v-if="plugins.includes(connection.id) && !connection.enabled" class="text-2xs text-muted">
              The access is kept, but the agent cannot use it while it stays disabled.
            </p>
            <p v-else-if="connection.status.message" class="truncate text-2xs text-muted">
              {{ connection.status.message }}
            </p>
          </div>
          <RouterLink :to="`/plugins/${connection.pluginId}`" class="inline-flex min-h-11 items-center gap-1 text-xs font-medium text-accent hover:underline phone:ml-auto">
            {{ entry.id === 'onepassword' ? 'Configure account' : 'Configure' }}<Icon :name="ArrowUpRight" :size="13" />
          </RouterLink>
          <PluginGrantEditor
            v-if="entry.manifest"
            :key="`${connection.id}:${editorRevisions[connection.id] ?? 0}`"
            :model-value="grants"
            :manifest="entry.manifest"
            :instance-id="connection.id"
            :instance-name="connection.name"
            :supplier-name="supplierName(entry.id)"
            @update:model-value="update($event, entry.id, connection.id)"
          />
        </li>
      </ul>
      <p v-else class="px-5 py-4 text-sm text-muted phone:px-4">
        No {{ entry.manifest?.instances?.plural.toLowerCase() ?? 'instances' }} yet. <RouterLink :to="`/plugins/${entry.id}`" class="text-accent hover:underline">
          Add one ›
        </RouterLink>
      </p>
    </section>

    <p v-if="!grantable.length" class="rounded-xl border border-dashed border-line p-5 text-sm text-muted">
      No installed plugin gives agents access yet. <RouterLink to="/plugins" class="text-accent hover:underline">
        Browse plugins ›
      </RouterLink>
    </p>

    <section v-if="unusable.length" class="min-w-0 overflow-hidden rounded-xl border border-line bg-surface" aria-label="Unavailable plugin access">
      <header class="border-b border-line px-5 py-3.5 phone:px-4">
        <h3 class="text-sm! font-semibold">
          Unavailable access
        </h3>
      </header>
      <ul class="divide-y divide-line">
        <li v-for="connection in unusable" :key="connection.id" class="flex min-w-0 flex-wrap items-center gap-3 px-5 py-3 phone:px-4">
          <div class="min-w-0 flex-1">
            <p class="flex flex-wrap items-center gap-2 text-sm">
              <span class="min-w-0 truncate font-semibold">{{ packageName(connection.pluginId) }} · {{ connection.name }}</span>
              <AccessChip tone="unavailable">
                Unavailable
              </AccessChip>
            </p>
            <p class="text-2xs text-muted">
              Its plugin needs review or no longer gives agents access. The access is kept, but the agent cannot use it.
            </p>
          </div>
          <RouterLink :to="`/plugins/${connection.pluginId}`" class="inline-flex min-h-11 items-center gap-1 text-xs font-medium text-accent hover:underline">
            Review<Icon :name="ArrowUpRight" :size="13" />
          </RouterLink>
          <UiButton
            size="small"
            :aria-label="`Remove access to ${packageName(connection.pluginId)} ${connection.name}`"
            @click="remove(connection.id)"
          >
            <Icon :name="X" :size="13" />Remove
          </UiButton>
        </li>
      </ul>
    </section>

    <div v-if="missing.length" class="flex flex-wrap items-center gap-3 rounded-xl border border-line px-5 py-3 text-sm">
      <span class="min-w-0 flex-1 text-muted">{{ missing.length === 1 ? 'A granted instance was deleted.' : `${missing.length} granted instances were deleted.` }}</span>
      <AccessChip tone="missing">
        Not found
      </AccessChip>
      <UiButton
        size="small"
        aria-label="Remove deleted plugin instances"
        @click="missing.forEach(remove)"
      >
        <Icon :name="X" :size="13" />Remove
      </UiButton>
    </div>

    <section v-if="delegations.length" class="min-w-0 overflow-hidden rounded-xl border border-line bg-surface" aria-label="Answers as this agent">
      <header class="flex items-center gap-1 border-b border-line px-5 py-3 phone:px-4">
        <h3 class="text-sm! font-semibold">
          Answers as this agent
        </h3>
        <UiHelp about="Answers as this agent" text="External people talk to this agent through these instances." />
      </header>
      <ul class="divide-y divide-line">
        <li v-for="connection in delegations" :key="connection.id" class="flex min-w-0 items-start gap-3 px-5 py-3 phone:flex-wrap phone:px-4">
          <div class="min-w-0 flex-1">
            <p class="flex flex-wrap items-center gap-2 text-sm">
              <span class="min-w-0 font-semibold">{{ packageName(connection.pluginId) }} · Answers as this agent on {{ connection.name }}</span>
              <AccessChip tone="fixed">
                Set on the instance
              </AccessChip>
              <AccessChip v-if="suspended.includes(connection.id)" tone="unavailable">
                Suspended until reapproved
              </AccessChip>
            </p>
            <p class="mt-1 flex items-start gap-1.5 text-2xs text-muted">
              <Icon :name="TriangleAlert" :size="13" class="mt-px shrink-0 text-warning" />Changing this agent’s access suspends the bot until it is reapproved (you can reapprove when saving).
            </p>
          </div>
          <RouterLink :to="`/plugins/${connection.pluginId}`" class="inline-flex min-h-11 items-center gap-1 text-xs font-medium text-accent hover:underline phone:ml-auto">
            Open<Icon :name="ArrowUpRight" :size="13" />
          </RouterLink>
        </li>
      </ul>
    </section>
  </fieldset>
</template>
