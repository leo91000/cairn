<script setup lang="ts">
import type { IconName } from '../icons'
import { computed, inject } from 'vue'
import { useRoute } from 'vue-router'
import { signOut, state } from '../api'
import {
  Box,
  Inbox,
  LogOut,
  Plus,
  Robot,
  Search,
  Settings,
  Zap,
} from '../icons'
import { connectionTone, installationKey } from '../installation-context'
import { modifier } from '../shortcuts'
import { workspaceActionsKey } from '../workspace-actions'
import { workspaceSection } from '../workspace-section'
import AccountMenu from './AccountMenu.vue'
import Icon from './Icon.vue'

// The places of the workspace, always in reach at the left edge of wide windows. The list beside
// it follows the place that is open; phones keep their dock.
defineProps<{
  disabled: boolean
  badge: number
  badgeLabel: string
  urgent: boolean
}>()
const emit = defineEmits<{ shortcuts: [] }>()

const route = useRoute()
const actions = inject(workspaceActionsKey)!
const installation = inject(installationKey, null)
const current = computed(() => installation?.current.value ?? null)
const section = computed(() => workspaceSection(route.path))
// While the installation needs an update only its settings can open.
const recoveryOnly = computed(() => Boolean(state.installationUpdateRequired || state.protocolError || current.value?.updateRequired))

interface Place {
  to: string
  label: string
  icon: IconName
  section: ReturnType<typeof workspaceSection>
}

const places: Place[] = [
  {
    to: '/',
    label: 'Fil',
    icon: Inbox,
    section: 'fil',
  },
  {
    to: '/agents',
    label: 'Agents',
    icon: Robot,
    section: 'agents',
  },
  {
    to: '/rules',
    label: 'Rules',
    icon: Zap,
    section: 'rules',
  },
  {
    to: '/projects',
    label: 'Space',
    icon: Box,
    section: 'space',
  },
]
</script>

<template>
  <!-- Scrolling clips the names shown beside the icons, so it only starts once they no longer fit.
       A bar above the workspace takes height too: the rail measures itself, not the window. -->
  <div class="w-19 shrink-0 max-[1400px]:w-17 max-[1000px]:w-16 [container:rail/size]">
    <div
      class="nav-rail flex h-full flex-col items-center gap-1 py-3.5 [@container_rail_(height<=560px)]:overflow-x-hidden [@container_rail_(height<=560px)]:overflow-y-auto [@container_rail_(height<=560px)]:[scrollbar-width:none]"
    >
      <span aria-hidden="true" class="mb-2.5 grid size-10.5 shrink-0 place-items-center">
        <img src="/brand/cairn-stones.webp" alt="" class="h-9.5 w-auto">
      </span>
      <nav class="flex shrink-0 flex-col items-center gap-1" aria-label="Workspace navigation">
        <template v-if="!recoveryOnly">
          <RouterLink v-slot="{ href }" to="/chats" custom>
            <a
              :href="href"
              class="press mb-3 grid size-11 place-items-center rounded-[15px] bg-primary text-on-primary shadow-lift hover:bg-primary-hover"
              :class="{ 'pointer-events-none opacity-50': disabled }"
              aria-label="New conversation"
              :aria-disabled="disabled ? 'true' : undefined"
              :tabindex="disabled ? -1 : undefined"
              data-responsive-nav="/chats"
              data-tip="New conversation"
              data-kbd="C"
              data-side="right"
              @click="actions.followNewConversation($event)"
            ><Icon :name="Plus" :size="21" /></a>
          </RouterLink>
          <RouterLink
            v-for="place in places"
            :key="place.to"
            v-slot="{ href, navigate }"
            :to="place.to"
            custom
          >
            <a
              :href="href"
              class="rail-place press relative flex h-13.5 w-14.5 flex-col items-center justify-center gap-1 rounded-2xl text-2xs font-medium text-muted hover:bg-table-hover hover:text-ink"
              :class="{ 'bg-surface! font-semibold! text-accent! shadow-card': section === place.section, 'pointer-events-none opacity-50': disabled }"
              :aria-current="section === place.section ? 'page' : undefined"
              :aria-description="place.to === '/' && badge ? badgeLabel : undefined"
              :aria-disabled="disabled ? 'true' : undefined"
              :tabindex="disabled ? -1 : undefined"
              :data-responsive-nav="place.to"
              @click="disabled ? $event.preventDefault() : actions.followWorkspacePage($event, navigate, place.to)"
            >
              <Icon :name="place.icon" :size="20" />
              {{ place.label }}
              <span
                v-if="place.to === '/' && badge"
                aria-hidden="true"
                class="absolute top-1 right-1.5 grid h-4 min-w-4 place-items-center rounded-full px-1 text-[10.5px] leading-none font-bold tabular-nums ring-2 ring-table"
                :class="urgent ? 'bg-danger text-on-danger' : 'bg-accent text-on-brand'"
              >{{ badge }}</span>
            </a>
          </RouterLink>
        </template>
      </nav>
      <span class="min-h-2 flex-1" />
      <button
        v-if="!recoveryOnly"
        type="button"
        class="rail-tool"
        aria-label="Search workspace"
        data-responsive-nav="workspace-search"
        data-tip="Search"
        :data-kbd="`${modifier} K`"
        data-side="right"
        :disabled="disabled"
        @click="actions.search()"
      >
        <Icon :name="Search" :size="20" />
      </button>
      <RouterLink v-slot="{ href, navigate }" to="/settings" custom>
        <a
          :href="href"
          class="rail-tool"
          :class="{ 'bg-surface text-accent! shadow-card': section === 'settings', 'pointer-events-none opacity-50': disabled }"
          aria-label="Settings"
          :aria-current="section === 'settings' ? 'page' : undefined"
          :aria-disabled="disabled ? 'true' : undefined"
          :tabindex="disabled ? -1 : undefined"
          data-tip="Settings"
          data-kbd="G S"
          data-side="right"
          data-responsive-nav="/settings"
          @click="actions.followSettings($event, navigate)"
        ><Icon :name="Settings" :size="20" /></a>
      </RouterLink>
      <AccountMenu
        v-if="current"
        class="mt-1.5"
        :email="current.email"
        :disabled="current.disabled"
        :status="connectionTone(current, state.transportRoute)"
        responsive-nav
        rail
        shortcuts
        @settings="installation?.accountSettings($event)"
        @sign-out="installation?.signOut()"
        @shortcuts="emit('shortcuts')"
      />
      <button
        v-else
        type="button"
        class="rail-tool hover:bg-coral-soft! hover:text-coral!"
        aria-label="Sign out"
        data-tip="Sign out"
        data-side="right"
        :disabled="state.signingOut"
        @click="signOut"
      >
        <Icon :name="LogOut" :size="19" />
      </button>
    </div>
  </div>
</template>

<style scoped>
.rail-tool {
  display: grid;
  width: 44px;
  height: 44px;
  flex-shrink: 0;
  place-items: center;
  border-radius: 14px;
  color: var(--color-muted);
  transition: background-color 0.15s, color 0.15s;
}
.rail-tool:disabled { pointer-events: none; opacity: 0.5; }
.rail-tool:hover { background: var(--color-table-hover); color: var(--color-ink); }
</style>
