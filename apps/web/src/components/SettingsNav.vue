<script setup lang="ts">
import type { IconName } from '../icons'
import { computed, inject, nextTick } from 'vue'
import { useRoute, useRouter } from 'vue-router'
import { ownerPage, state } from '../api'
import { accountKeyboardFocusParam, installationHost } from '../beacon-location'
import {
  Activity,
  BookOpen,
  ChevronRight,
  FolderGit2,
  Plug,
  Robot,
  Server,
  Settings2,
  ShieldAlert,
  Users,
} from '../icons'
import { installationKey } from '../installation-context'
import { plainLinkActivation } from '../navigation-focus'
import { workspaceNavigationTarget } from '../router'
import { focusSettingsDestinationKey, integrationPaths, settingsKeyboardDestination } from '../settings-paths'
import Icon from './Icon.vue'

// Everything that equips the agents and configures Cairn, in one place: the settings sidebar on
// wide screens, the Settings screen itself on phones. Phones also reach the run journal here,
// since their dock only holds the Fil, Rules and Settings.
const props = withDefaults(defineProps<{ variant?: 'sidebar' | 'page', disabled?: boolean }>(), { variant: 'sidebar', disabled: false })
const route = useRoute()
const router = useRouter()
const focusDestination = inject(focusSettingsDestinationKey)
const installation = inject(installationKey, null)
const navigationDisabled = computed(() => props.disabled || Boolean(installation?.current.value?.disabled))
const recoveryOnly = computed(() => Boolean(state.installationUpdateRequired || state.protocolError || installation?.current.value?.updateRequired))

interface Item {
  to: string
  label: string
  icon: IconName
  matches?: string[]
  danger?: boolean
}

const groups = computed<Array<{ title: string, items: Item[] }>>(() => [
  ...(props.variant === 'page' ? [{ title: 'Activity', items: [{ to: '/runs', label: 'Runs', icon: Activity }] }] : []),
  {
    title: 'Workspace',
    items: [
      { to: '/agents', label: 'Agents', icon: Robot },
      { to: '/projects', label: 'Projects', icon: FolderGit2 },
      { to: '/skills', label: 'Skills', icon: BookOpen },
      {
        to: '/connections',
        label: 'Integrations',
        icon: Plug,
        matches: integrationPaths,
      },
      { to: '/nodes', label: 'Nodes', icon: Server },
    ],
  },
  {
    title: 'Installation',
    items: [{
      to: '/settings/installation',
      label: 'Installation',
      icon: Settings2,
      matches: ['/settings/coding-agents'],
    }],
  },
  {
    title: 'You',
    items: [{ to: '/settings/account', label: 'Account', icon: Users }],
  },
  {
    title: '',
    items: [{
      to: '/settings/sensitive',
      label: 'Sensitive zone',
      icon: ShieldAlert,
      danger: true,
    }],
  },
].map(group => ({
  ...group,
  items: group.items.filter(item => (state.installationRole === 'owner' || !ownerPage(item.to))
    && (!recoveryOnly.value || item.to.startsWith('/settings'))),
})).filter(group => group.items.length))

function active(item: Item) {
  return [item.to, ...item.matches ?? []].some(path => route.path === path || route.path.startsWith(`${path}/`))
    || (item.to === '/settings/account' && route.path === '/settings' && props.variant === 'sidebar')
}

async function followSection(event: MouseEvent, item: Item, navigate: (event: MouseEvent) => Promise<unknown>) {
  if (navigationDisabled.value) {
    event.preventDefault()
    return
  }

  const keyboard = event.detail === 0 && plainLinkActivation(event)
  if (keyboard && installationHost && item.to === '/settings/account') {
    event.preventDefault()
    await router.push({ path: item.to, query: { [accountKeyboardFocusParam]: '1' } })
    return
  }

  const focusInPage = keyboard && (props.variant === 'sidebar' || !item.to.startsWith('/settings/'))
  const destination = focusInPage ? settingsKeyboardDestination(item.to, route.path) : item.to
  if (focusInPage && destination === route.path) {
    event.preventDefault()
    focusDestination?.()
    return
  }

  if (focusInPage) {
    const target = workspaceNavigationTarget(router.resolve(item.to), true)
    if (typeof target !== 'string') {
      event.preventDefault()
      await router.push(target)
      return
    }
  }

  await navigate(event)
  await nextTick()
  if (focusInPage && route.path === destination)
    focusDestination?.()
}
</script>

<template>
  <nav aria-label="Settings sections" class="grid content-start" :class="variant === 'page' ? 'gap-5' : 'gap-4'">
    <div v-for="group in groups" :key="group.title || 'sensitive'">
      <p v-if="group.title" class="mb-1 px-2 text-[11px] font-bold uppercase tracking-[0.06em] text-muted" :class="variant === 'page' ? 'px-4 text-xs' : ''">
        {{ group.title }}
      </p>
      <div :class="variant === 'page' ? 'overflow-hidden rounded-2xl border border-line bg-surface' : 'grid gap-px'">
        <RouterLink
          v-for="item in group.items"
          :key="item.to"
          v-slot="{ href, navigate }"
          :to="item.to"
          custom
        >
          <a
            :href="href"
            class="flex items-center gap-2.5 text-[13.5px] font-medium transition-colors focus-visible:outline-2 focus-visible:-outline-offset-2 focus-visible:outline-accent"
            :class="[
              variant === 'page' ? 'min-h-12 border-b border-line px-4 first:rounded-t-2xl last:rounded-b-2xl last:border-0 hover:bg-hover' : 'h-8 rounded-lg px-2',
              item.danger
                ? active(item) ? 'bg-danger-surface font-semibold text-danger shadow-arcade' : 'text-danger hover:bg-danger-surface'
                : active(item) ? 'bg-surface font-semibold text-ink shadow-arcade' : 'text-muted hover:bg-hover hover:text-ink',
              navigationDisabled ? 'pointer-events-none opacity-50' : '',
            ]"
            :aria-current="active(item) ? 'page' : undefined"
            :aria-disabled="navigationDisabled ? 'true' : undefined"
            :tabindex="navigationDisabled ? -1 : undefined"
            :data-integrations-entry="item.matches === integrationPaths ? '' : undefined"
            :data-responsive-nav="item.to"
            @click="(event) => followSection(event, item, navigate)"
          >
            <Icon :name="item.icon" :size="16" class="shrink-0" />{{ item.label }}
            <Icon
              v-if="variant === 'page'"
              :name="ChevronRight"
              :size="16"
              class="ml-auto text-subtle"
            />
          </a>
        </RouterLink>
      </div>
    </div>
  </nav>
</template>
