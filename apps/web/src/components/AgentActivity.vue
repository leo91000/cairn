<script setup lang="ts">
import type { SectionId } from '../agent-access'
import type { IconName } from '../icons'
import { computed, inject, useId } from 'vue'
import { useRouter } from 'vue-router'
import { listHookRules } from '../../../../packages/contracts/generated/listHookRules'
import { api } from '../api'
import {
  filFilter,
  filProject,
  filSearchFocused,
  filSearchOpen,
} from '../fil-view'
import { agentActivity } from '../signal'
import { workspaceFilKey } from '../workspace-actions'
import ActivityRules from './ActivityRules.vue'
import Icon from './Icon.vue'
import WorkActivity from './WorkActivity.vue'

// What one agent is doing, what it did, the rules that start it and what it works with.
const props = defineProps<{
  agentId: string
  name: string
  glance: {
    section: SectionId
    icon: IconName
    iconClass?: string
    text: string
    label: string
  }[]
}>()
const emit = defineEmits<{ open: [section: SectionId] }>()
const shell = inject(workspaceFilKey)!
const router = useRouter()
const id = useId()
const activity = computed(() => agentActivity(shell.fil.value, props.agentId))

/** The Fil lists every conversation once it shows all projects: it opens filtered on this agent. */
async function showAll() {
  const before = [filFilter.value, filSearchOpen.value, filProject.value] as const
  filFilter.value = props.name
  filProject.value = ''
  filSearchOpen.value = true
  filSearchFocused.value = true
  // Unsaved changes can keep the person here: the Fil stays as it was.
  if (await router.push('/')) {
    [filFilter.value, filSearchOpen.value, filProject.value] = before
    filSearchFocused.value = false
  }
}

const rules = async () => (await listHookRules(api, { agentId: props.agentId })).rules
</script>

<template>
  <div class="grid min-w-0 grid-cols-[minmax(0,1fr)_288px] gap-x-11 gap-y-8 @max-[760px]:grid-cols-1">
    <WorkActivity
      :activity="activity"
      :name="name"
      :quiet="`Nothing in progress. Give ${name} a task below.`"
      :place="item => item.project"
      @all="showAll"
    />

    <div class="grid min-w-0 grid-cols-1 content-start gap-8">
      <ActivityRules
        title="Rules it follows"
        :name="name"
        :read="rules"
        :all="{ path: '/rules', query: { agent: agentId } }"
      >
        Nothing starts it on its own.
        <RouterLink :to="{ path: '/rules/new', query: { agent: agentId } }" class="font-semibold text-accent hover:underline">
          Add a rule
        </RouterLink>
      </ActivityRules>

      <section :aria-labelledby="`${id}-glance`">
        <h2 :id="`${id}-glance`" class="mb-1 text-base! font-bold!">
          At a glance
        </h2>
        <ul class="-mx-2.5 grid grid-cols-1">
          <li v-for="item in glance" :key="item.section">
            <button
              type="button"
              class="flex min-h-9 w-full min-w-0 items-center gap-2.5 rounded-lg px-2.5 py-1.5 text-left text-[13px] text-ink hover:bg-hover focus-visible:outline-2 focus-visible:-outline-offset-2 focus-visible:outline-accent phone:min-h-11"
              @click="emit('open', item.section)"
            >
              <Icon
                :name="item.icon"
                :size="16"
                class="shrink-0"
                :class="item.iconClass ?? 'text-muted'"
              />
              <span class="sr-only">{{ item.label }}: </span><span class="min-w-0 truncate" :title="item.text">{{ item.text }}</span>
            </button>
          </li>
        </ul>
      </section>
    </div>
  </div>
</template>
