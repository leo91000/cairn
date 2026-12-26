<script setup lang="ts">
import type { IconName } from '../icons'
import type { SpaceNote } from '../space-status'
import {
  computed,
  inject,
  nextTick,
  ref,
  useId,
  watch,
} from 'vue'
import { useRoute, useRouter } from 'vue-router'
import { ownerPage, state } from '../api'
import { accountKeyboardFocusParam, installationHost } from '../beacon-location'
import {
  Bell,
  BookOpen,
  ChevronRight,
  FolderGit2,
  History,
  House,
  KeyRound,
  Plug,
  Robot,
  Server,
  ShieldCheck,
  SunMoon,
  TriangleAlert,
  UserRound,
  Users,
} from '../icons'
import { installationKey } from '../installation-context'
import { keepFocusOn, plainLinkActivation } from '../navigation-focus'
import { workspaceNavigationTarget } from '../router'
import { focusSettingsDestinationKey, integrationPaths, settingsKeyboardDestination } from '../settings-paths'
import { installationUnread, settingsSectionId, settingsSectionRequest } from '../settings-sections'
import Icon from './Icon.vue'

// Everything that equips the agents and configures Cairn. Beside the rail each `scope` is its own
// list: the space the agents work in, or the settings. The phone's Settings screen shows both.
const props = withDefaults(defineProps<{
  variant?: 'sidebar' | 'page'
  scope?: 'all' | 'space' | 'settings'
  disabled?: boolean
  /** What each place of the space says of itself, by path. */
  notes?: Record<string, SpaceNote | undefined>
}>(), { variant: 'sidebar', scope: 'all', disabled: false })
const id = useId()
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
  /** A part of the page, listed beside it on wide screens. */
  section?: string
  owner?: boolean
  /** Shown once the installation has answered. */
  answered?: boolean
}

const groups = computed(() => ([
  {
    title: props.scope === 'all' ? 'Workspace' : '',
    items: [
      { to: '/agents', label: 'Agents', icon: Robot },
      { to: '/projects', label: 'Projects', icon: FolderGit2 },
      {
        to: '/connections',
        label: 'Connections',
        icon: Plug,
        matches: integrationPaths,
      },
      { to: '/nodes', label: 'Machines', icon: Server },
      { to: '/skills', label: 'Skills', icon: BookOpen },
    ],
  },
  {
    title: 'You',
    items: [
      { to: '/settings/account', label: 'Account', icon: UserRound },
      {
        to: '/settings/account',
        section: 'sign-in',
        label: 'Sign-in and devices',
        icon: ShieldCheck,
      },
      {
        to: '/settings/account',
        section: 'notifications',
        label: 'Notifications',
        icon: Bell,
      },
      {
        to: '/settings/account',
        section: 'appearance',
        label: 'Appearance',
        icon: SunMoon,
      },
    ],
  },
  {
    title: installation?.current.value?.name ?? 'Installation',
    items: [
      {
        to: '/settings/installation',
        label: 'Installation',
        icon: House,
        matches: ['/settings/coding-agents'],
      },
      {
        to: '/settings/installation',
        section: 'people',
        label: 'People',
        icon: Users,
        owner: true,
      },
      {
        to: '/settings/installation',
        section: 'tokens',
        label: 'Access tokens',
        icon: KeyRound,
        owner: true,
        answered: true,
      },
      {
        to: '/settings/installation',
        section: 'changes',
        label: 'Recent changes',
        icon: History,
        owner: true,
        answered: true,
      },
      {
        to: '/settings/sensitive',
        label: 'Sensitive zone',
        icon: TriangleAlert,
        danger: true,
      },
    ],
  },
] satisfies Array<{ title: string, items: Item[] }> as Array<{ title: string, items: Item[] }>).filter((_, index) => props.scope === 'all' || (props.scope === 'space') === (index === 0)).map(group => ({
  ...group,
  // Beside the rail, agents have their own place.
  items: group.items.filter(item => (props.scope === 'all' || item.to !== '/agents') && (state.installationRole === 'owner' || !ownerPage(item.to))
    && (!recoveryOnly.value || item.to.startsWith('/settings')) && (!item.section || listed(item))),
})).filter(group => group.items.length))

/** The parts their page shows now: the installation's own need its answers, and most need a Cairn account. */
function listed(item: Item) {
  return props.variant === 'sidebar' && (!item.owner || state.installationRole === 'owner')
    && (!item.answered || (!recoveryOnly.value && !installationUnread.value))
    && (item.section === 'appearance' || Boolean(installation?.current.value))
}

// Each place of the space says how it is doing under its name.
const roomy = computed(() => props.scope === 'space')
const noteTones = { danger: 'font-semibold text-danger', warning: 'font-semibold text-warning' }

function noteId(item: Item) {
  return `${id}${item.to.replace('/', '-')}`
}

const list = ref<HTMLElement>()
// A part leaves the list once its page could not be read: the keyboard goes to the entry of that page.
watch(installationUnread, async (unread) => {
  const held = document.activeElement
  if (!unread || !(held instanceof HTMLElement) || !list.value?.contains(held))
    return

  const path = held.dataset.responsiveNav
  await nextTick()
  keepFocusOn(held, list.value?.querySelector<HTMLElement>(`[data-responsive-nav="${path}"]`))
})

const namedSection = computed(() => settingsSectionId(route.path === '/settings' ? 'account' : route.path.slice('/settings/'.length), route.hash))
// An address can name a part that is not listed now: its page is then the current entry.
const openSection = computed(() => {
  const id = namedSection.value
  return groups.value.some(group => group.items.some(item => item.section === id)) ? id : undefined
})

/** Moving within a page keeps its address parameters: they say where the person came from, with which drafts. */
function link(item: Item) {
  return {
    path: item.to,
    query: item.to.startsWith('/settings/') && route.path === item.to ? route.query : {},
    hash: item.section ? `#${item.section}` : '',
  }
}

function active(item: Item) {
  if (props.variant === 'sidebar' && item.to.startsWith('/settings/') && item.section !== (item.to === '/settings/sensitive' ? undefined : openSection.value))
    return false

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
    const target = link(item)
    await router.push({ ...target, query: { ...target.query, [accountKeyboardFocusParam]: '1' } })
    return
  }

  if (item.section && plainLinkActivation(event)) {
    const target = workspaceNavigationTarget(router.resolve(link(item)), keyboard)
    if (typeof target === 'string') {
      await navigate(event)
    }
    else {
      event.preventDefault()
      await router.push(target)
    }

    if (route.path === item.to && settingsSectionId(item.to.slice('/settings/'.length), route.hash) === item.section)
      settingsSectionRequest.value = { id: item.section, keyboard }

    return
  }

  const focusInPage = keyboard && (props.variant === 'sidebar' || !item.to.startsWith('/settings/'))
  const destination = focusInPage ? settingsKeyboardDestination(item.to, route.path) : item.to
  if (focusInPage && destination === route.path && !namedSection.value) {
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
  <nav
    ref="list"
    :aria-label="scope === 'space' ? 'Space sections' : 'Settings sections'"
    class="grid grid-cols-1 content-start"
    :class="variant === 'page' ? 'gap-5' : groups[0]?.title ? 'gap-4 pt-2.5' : 'gap-3'"
  >
    <div v-for="(group, index) in groups" :key="index">
      <p
        v-if="group.title"
        class="mb-1 truncate text-xs font-semibold text-muted"
        :class="variant === 'page' ? 'px-4' : 'px-2.5'"
        :title="group.title"
      >
        {{ group.title }}
      </p>
      <div :class="variant === 'page' ? 'overflow-hidden rounded-card border border-line bg-surface' : 'grid gap-px'">
        <RouterLink
          v-for="item in group.items"
          :key="`${item.to}#${item.section ?? ''}`"
          v-slot="{ href, navigate }"
          :to="link(item)"
          custom
        >
          <a
            :href="href"
            class="flex items-center gap-2.5 text-[13.5px] font-medium transition-colors focus-visible:outline-2 focus-visible:-outline-offset-2 focus-visible:outline-accent"
            :class="[
              variant === 'page' ? 'min-h-12 border-b border-line px-4 first:rounded-t-card last:rounded-b-card last:border-0 hover:bg-hover' : roomy ? 'min-h-15.5 gap-3! rounded-[14px] px-2.5 py-2.5' : 'h-10 gap-3! rounded-[14px] px-2.5',
              item.danger
                ? active(item) ? 'bg-danger-surface font-semibold text-danger shadow-card' : 'text-danger hover:bg-danger-surface'
                : active(item) ? 'bg-surface font-semibold text-ink shadow-card' : variant === 'page' ? 'text-ink' : 'text-ink/85 hover:bg-table-hover hover:text-ink',
              navigationDisabled ? 'pointer-events-none opacity-50' : '',
            ]"
            :aria-current="active(item) ? item.section ? 'location' : 'page' : undefined"
            :aria-disabled="navigationDisabled ? 'true' : undefined"
            :tabindex="navigationDisabled ? -1 : undefined"
            :aria-label="notes?.[item.to] ? item.label : undefined"
            :aria-describedby="notes?.[item.to] ? noteId(item) : undefined"
            :data-integrations-entry="item.matches === integrationPaths ? '' : undefined"
            :data-responsive-nav="item.to"
            @click="(event) => followSection(event, item, navigate)"
          >
            <span v-if="roomy" class="grid size-10 shrink-0 place-items-center rounded-xl" :class="active(item) ? 'bg-soft text-accent' : 'bg-variant text-ink'"><Icon :name="item.icon" :size="19" /></span>
            <Icon
              v-else
              :name="item.icon"
              :size="18"
              class="shrink-0"
              :class="item.danger ? '' : active(item) ? 'text-accent' : 'text-muted'"
            />
            <span class="min-w-0 leading-snug" :class="{ 'flex-1': notes }">
              <span class="block truncate" :class="{ 'text-sm font-semibold text-ink': roomy }">{{ item.label }}</span>
              <span
                v-if="notes?.[item.to]"
                :id="noteId(item)"
                class="block truncate text-[13px]"
                :class="notes[item.to]!.tone ? noteTones[notes[item.to]!.tone!] : 'font-normal text-muted'"
              >{{ notes[item.to]!.text }}</span>
            </span>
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
