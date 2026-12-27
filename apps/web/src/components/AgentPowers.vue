<script setup lang="ts">
import type { AgentAccess } from '../agent-access'
import type { IconName } from '../icons'
import { computed } from 'vue'
import { alwaysAvailable } from '../agent-access'
import {
  Bot,
  GitFork,
  Globe,
  Lock,
  Shield,
} from '../icons'
import Icon from './Icon.vue'
import UiButton from './UiButton.vue'
import UiHelp from './UiHelp.vue'
import UiSwitch from './UiSwitch.vue'

// What the agent may do beyond its own work. One line says it plainly; the rest is behind the "i".
const props = defineProps<{
  owner: boolean
  disabled: boolean
  /** Machines it may take for itself, as already worded for the page. */
  exclusive: string
  profile?: {
    detail: string
    stored: boolean
    inUse: boolean
    deleting: boolean
  }
}>()
const emit = defineEmits<{ openNodes: [], deleteProfile: [] }>()
const access = defineModel<AgentAccess>('access', { required: true })

interface Power {
  key: 'delegation' | 'browser' | 'installation' | 'agentAdministration'
  icon: IconName
  title: string
  summary: string
  detail: string
  strong?: boolean
  disabled?: boolean
}

const powers = computed<Power[]>(() => [
  {
    key: 'delegation',
    icon: GitFork,
    title: 'Give work to other agents',
    summary: 'It starts conversations that report back to it.',
    detail: 'Hand tasks from a conversation to new conversations that report back to it, on any coding agent and model. Each runs as this agent, or as another agent whose access this one covers, in its own workspace. Agents with this permission can delegate further. The whole tree shares a limit of 5 concurrent delegated tasks by default. Stopping a task stops its active descendants.',
  },
  {
    key: 'browser',
    icon: Globe,
    title: 'Use a browser',
    summary: 'Its sign-ins are encrypted and kept between tasks. It can read their cookies.',
    detail: 'Provides the managed cairn_browser MCP server (Patchright Chrome) as the default browser in Firecracker VMs and native machines, with an encrypted persistent profile shared across this agent’s conversations. The agent can type any text, passwords included; credentials kept in 1Password or a file are typed by Cairn without being shown to the agent, and the agent can attempt to solve CAPTCHA challenges itself with the browser tools. The agent can run JavaScript in pages, so it can read the cookies and web storage of sites where its profile is signed in.',
  },
  {
    key: 'installation',
    icon: Shield,
    title: 'Manage this installation',
    summary: 'It manages every agent, project, skill, MCP connection and conversation, and can pass its permissions on to other agents, who keep them if you turn this off.',
    detail: 'Manage projects, skills, MCP connections and conversations across the installation. In a direct conversation written only by you, this agent can create agents and grant its own permissions, including plugin credentials, to idle agents used only by you and your rules. Grants remain after you turn this off.',
    strong: true,
    disabled: !!access.value.agentAdministration,
  },
  ...(props.owner
    ? [{
        key: 'agentAdministration' as const,
        icon: Bot,
        title: 'Grant native administrator access',
        summary: access.value.installation ? 'It can also grant passwordless sudo on approved machines.' : 'Needs “Manage this installation”.',
        detail: 'In a direct conversation written only by you, this agent can also grant passwordless sudo on approved native hosts. This mode restricts all profile edits to agents within its own access. Only you can enable it or share agents with accounts. Earlier grants remain in place.',
        strong: true,
        disabled: !access.value.installation,
      }]
    : []),
])
</script>

<template>
  <div class="grid gap-3">
    <ul class="divide-y divide-line rounded-[18px] border border-line bg-surface px-5 py-1.5 phone:px-4">
      <li v-for="power in powers" :key="power.key" class="flex items-start gap-3.5 py-3.5">
        <Icon
          :name="power.icon"
          :size="19"
          class="mt-0.5 shrink-0"
          :class="power.strong ? 'text-coral' : 'text-muted'"
        />
        <div class="min-w-0 flex-1">
          <div class="flex min-w-0 items-center gap-1">
            <h3 class="font-sans text-sm! leading-snug! font-semibold!">
              {{ power.title }}
            </h3>
            <UiHelp :about="power.title" :text="power.detail" />
          </div>
          <p class="text-xs leading-relaxed text-muted">
            {{ power.summary }}
          </p>
          <div v-if="power.key === 'browser' && profile" class="mt-1.5 flex flex-wrap items-center gap-x-3 gap-y-2 text-xs text-muted">
            <p class="min-w-0 flex-1 basis-60">
              {{ profile.detail }}
            </p>
            <UiButton
              v-if="profile.stored"
              size="small"
              variant="danger-outline"
              :disabled="profile.inUse || profile.deleting"
              @click="emit('deleteProfile')"
            >
              {{ profile.deleting ? 'Deleting…' : 'Delete profile' }}
            </UiButton>
          </div>
        </div>
        <UiSwitch
          :model-value="!!access[power.key]"
          :disabled="disabled || power.disabled"
          :power="power.strong"
          :label="power.title"
          @update:model-value="access[power.key] = $event"
        />
      </li>
      <li class="flex items-start gap-3.5 py-3.5">
        <Icon :name="Lock" :size="19" class="mt-0.5 shrink-0 text-muted" />
        <div class="min-w-0 flex-1">
          <div class="flex min-w-0 items-center gap-1">
            <h3 class="font-sans text-sm! leading-snug! font-semibold!">
              Exclusive reservation
            </h3>
            <UiHelp about="Exclusive reservation" text="During intensive work it may suspend all other conversations on the machines you choose, for up to 15 minutes per request (1 hour with renewals). They resume automatically." />
          </div>
          <p class="wrap-anywhere text-xs leading-relaxed text-muted">
            {{ exclusive }}
          </p>
        </div>
        <button
          type="button"
          class="press min-h-8.5 shrink-0 rounded-[10px] bg-variant px-3 text-[13px] font-semibold text-ink hover:bg-hover focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-accent phone:min-h-11"
          @click="emit('openNodes')"
        >
          Set per machine
        </button>
      </li>
    </ul>
    <div class="flex items-center gap-1 px-1 text-xs">
      <p class="font-semibold text-ink">
        Always available
        <span class="block font-normal text-muted">Deliverables, even by public link, waits, machines and results.</span>
      </p>
      <UiHelp about="Always available" :text="alwaysAvailable" />
    </div>
  </div>
</template>
