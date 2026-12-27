<script setup lang="ts">
import type { IconName } from '../icons'
import type { PluginEntry } from '../plugins'
import { computed, nextTick, ref } from 'vue'
import { installPluginPackage } from '../../../../packages/contracts/generated/installPluginPackage'
import { api, notify } from '../api'
import Icon from '../components/Icon.vue'
import Modal from '../components/Modal.vue'
import PluginMark from '../components/PluginMark.vue'
import PluginReview from '../components/PluginReview.vue'
import UiAlert from '../components/UiAlert.vue'
import UiButton from '../components/UiButton.vue'
import UiHelp from '../components/UiHelp.vue'
import {
  ArrowUpRight,
  BookOpen,
  ChevronRight,
  Plus,
  Puzzle,
  ShieldCheck,
  Upload,
  Users,
} from '../icons'
import {
  keepFocusOn,
  restoreUnclaimedFocus,
  useRecoveredFocus,
  useSteadyFocus,
} from '../navigation-focus'
import { usePluginAgentDisplay } from '../plugin-agent-display'
import { effortLabels, pluginSetup } from '../plugin-setup'
import {
  capabilityLabels,
  connectionState,
  contributions,
  delegates,
  instanceNoun,
  needsWorker,
} from '../plugins'
import { usePluginCatalog } from '../space-status'

const {
  catalog,
  loaded,
  error: loadError,
  load,
  retry,
} = usePluginCatalog()
const { agentIds, grantStatus } = usePluginAgentDisplay(() => catalog.value.connections.some(connection =>
  catalog.value.packages.some(entry => entry.id === connection.pluginId && entry.manifest?.agentAccess)))
const error = ref('')
const failure = ref<HTMLElement>()
const installedHeading = ref<HTMLElement>()
useRecoveredFocus(failure, () => !!loadError.value)
const reviewing = ref<PluginEntry>()
const installing = ref(false)
const files = ref<File[]>([])
const busy = ref(false)
const guide = 'https://github.com/leo91000/cairn/blob/main/docs/PLUGINS.md'

interface Card {
  entry: PluginEntry
  to?: string
  capabilities: [IconName, string][]
  status: { label: string, tone: 'ok' | 'muted' | 'coral' | 'warn' }
  meta: string
  requests: number
  action: 'Set up' | 'Manage' | 'Review'
  /** What connecting takes, until the first instance exists. */
  effort?: { label: string, tone: 'warn' | 'accent' }
}

const tones = {
  ok: 'bg-[light-dark(#dff3ee,#163a33)] text-success',
  muted: 'bg-hover text-muted',
  coral: 'bg-coral-soft text-danger',
  warn: 'bg-warning-surface text-warning',
}

function card(entry: PluginEntry): Card {
  const connections = catalog.value.connections.filter(item => item.pluginId === entry.id)
  const requests = connections.reduce((count, connection) => count + connection.requests.length, 0)
  const capabilities = [
    ...(entry.manifest?.capabilities ?? []).map(name => capabilityLabels[name] ?? [ShieldCheck, name] as [IconName, string]),
    ...contributions(entry.manifest),
  ]

  if (entry.status === 'needs_approval' || entry.status === 'invalid') {
    return {
      entry,
      capabilities,
      status: entry.status === 'invalid' ? { label: 'Invalid', tone: 'coral' } : { label: 'Needs approval', tone: 'warn' },
      meta: entry.manifest ? `Version ${entry.versions.at(-1)?.version}` : 'Check the package files',
      requests: 0,
      action: 'Review',
    }
  }

  const online = connections.filter(connection => connectionState(connection).tone === 'ok').length
  const noun = instanceNoun(entry.manifest, connections.length).toLowerCase()
  const agents = new Set(connections.flatMap(agentIds)).size
  const summary = grantStatus.value || `${agents} agent${agents === 1 ? '' : 's'} authorized`
  const granted = entry.manifest?.agentAccess ? ` · ${summary}` : ''
  const effort = pluginSetup(entry).effort
  return {
    entry,
    to: `/plugins/${entry.id}`,
    capabilities: delegates(entry.manifest) ? [...capabilities, [Users, 'External people']] : capabilities,
    status: entry.status === 'update'
      ? { label: 'Update to review', tone: 'warn' }
      : !connections.length
          ? { label: 'Not set up', tone: 'muted' }
          : online
            ? { label: `${online} ${needsWorker(entry.manifest) ? 'online' : 'ready'}`, tone: 'ok' }
            : connectionState(connections[0]),
    meta: connections.length ? `${connections.length} ${noun}${granted}` : `Version ${entry.active}`,
    requests,
    action: connections.length ? 'Manage' : 'Set up',
    effort: !connections.length && effort ? { label: effortLabels[effort], tone: effort === 'app' ? 'warn' : 'accent' } : undefined,
  }
}

const cards = computed(() => catalog.value.packages.map(card))

const soon = [
  { id: 'slack', name: 'Slack', detail: 'Bot in channels and DMs' },
  { id: 'telegram', name: 'Telegram', detail: 'Chat with an agent on the go' },
  { id: 'linear', name: 'Linear', detail: 'Start agent conversations from issues' },
]

/** The card just reviewed becomes a link, or leaves with its package: the keyboard stays there. */
async function reviewed(id: string) {
  await load().catch(() => {})
  await nextTick()
  restoreUnclaimedFocus(document, document.querySelector<HTMLElement>(`[data-plugin="${CSS.escape(id)}"]`) ?? installedHeading.value)
}

// An approved package opens its page instead of its review: its card is another element.
useSteadyFocus((held) => {
  const plugin = held.closest<HTMLElement>('[data-plugin]')?.dataset.plugin
  return plugin ? () => document.querySelector<HTMLElement>(`[data-plugin="${CSS.escape(plugin)}"]`) ?? installedHeading.value : undefined
})

/** A chosen file's path inside the package: its folder's own name is dropped. */
function packagePath(file: File) {
  const path = file.webkitRelativePath || file.name
  return path.includes('/') ? path.slice(path.indexOf('/') + 1) : path
}

/** Reads a package (JSON/TOML manifest, main.luau and its modules) and installs it inactive. */
async function install() {
  const held = document.activeElement
  busy.value = true
  error.value = ''
  try {
    const manifests = files.value.filter(file => ['manifest.json', 'manifest.toml'].includes(packagePath(file)))
    if (manifests.length !== 1)
      throw new Error('Choose exactly one manifest.json or manifest.toml.')
    const manifest = manifests[0]
    const source = files.value.find(file => packagePath(file) === 'main.luau')
    if (!manifest || !source)
      throw new Error('Choose the package’s manifest.json or manifest.toml and main.luau, or its folder.')
    const modules: Record<string, string> = {}
    for (const file of files.value) {
      const path = packagePath(file)
      if (path.endsWith('.luau') && path !== 'main.luau')
        modules[path] = await file.text()
    }

    const installed = await installPluginPackage(api, {
      manifest: await manifest.text(),
      manifestFormat: packagePath(manifest).endsWith('.toml') ? 'toml' : 'json',
      source: await source.text(),
      modules,
    })
    installing.value = false
    files.value = []
    // A list that cannot be read now has its own message: the package is installed all the same.
    await load().catch(() => {})
    notify(`${installed.manifest!.name} installed · review it to activate`)
    reviewing.value = catalog.value.packages.find(entry => entry.id === installed.manifest!.id)
  }
  catch (e) {
    error.value = e instanceof SyntaxError ? 'manifest.json is not valid JSON.' : (e as Error).message
  }
  finally {
    busy.value = false
    await nextTick()
    keepFocusOn(held, null)
  }
}
</script>

<template>
  <div class="@container">
    <div class="page-heading mb-7 flex flex-wrap items-end justify-between gap-4 phone:mb-5">
      <div class="flex min-w-0 items-center gap-1.5">
        <h1>Plugins</h1>
        <UiHelp about="Plugins" text="New abilities for your agents, and new places to reach them. A plugin runs isolated and only gets the access you approve." />
      </div>
      <div class="flex flex-wrap items-center gap-1">
        <a
          :href="guide"
          target="_blank"
          rel="noopener"
          class="inline-flex items-center gap-1.5 rounded-lg px-3 py-2 text-[13px] font-semibold text-muted hover:bg-hover hover:text-ink phone:hidden"
        >
          <Icon :name="BookOpen" :size="14" />Build a plugin
        </a>
        <UiButton @click="installing = true; error = ''">
          <Icon :name="Upload" :size="15" />Install package
        </UiButton>
      </div>
    </div>
    <UiAlert v-if="error && !installing" class="mb-4">
      {{ error }}
    </UiAlert>
    <UiAlert v-if="loadError" class="mb-4">
      <div ref="failure" class="flex flex-wrap items-center justify-between gap-2">
        <span>The plugins could not be loaded. {{ loadError }}</span>
        <UiButton size="small" @click="retry()">
          Try again
        </UiButton>
      </div>
    </UiAlert>
    <p v-if="!loaded && !loadError" role="status" class="py-6 text-muted">
      Loading plugins…
    </p>

    <section v-if="loaded" aria-labelledby="plugins-installed">
      <h2
        id="plugins-installed"
        ref="installedHeading"
        tabindex="-1"
        class="mb-3 outline-none text-base! font-bold!"
      >
        Installed <span class="ml-1 text-[13px] font-medium text-muted">{{ cards.length }}</span>
      </h2>
      <div class="grid grid-cols-2 gap-3.5 tablet:grid-cols-1">
        <component
          :is="item.to ? 'RouterLink' : 'button'"
          v-for="item in cards"
          :key="item.entry.id"
          :to="item.to"
          :data-plugin="item.entry.id"
          :aria-label="`${item.entry.manifest?.name ?? item.entry.id} · ${item.action}`"
          :aria-describedby="`plugin-${item.entry.id}-about plugin-${item.entry.id}-status`"
          class="lift flex flex-col gap-4 rounded-[20px] border border-line bg-surface p-5 text-left text-ink"
          @click="item.to ? undefined : reviewing = item.entry"
        >
          <span class="flex items-start gap-3">
            <PluginMark :plugin="item.entry.id" :brand="item.entry.manifest?.brand" :size="46" />
            <span class="min-w-0 flex-1">
              <span class="flex items-center gap-2">
                <span class="truncate text-[15px] font-bold tracking-[-0.01em]">{{ item.entry.manifest?.name ?? item.entry.id }}</span>
                <span v-if="item.entry.builtin" class="rounded-full bg-soft px-2 py-0.5 text-2xs font-semibold text-accent">Built-in</span>
                <span v-else class="rounded-full bg-hover px-2 py-0.5 text-2xs font-semibold text-muted">Installed</span>
              </span>
              <span :id="`plugin-${item.entry.id}-about`" class="mt-1 block text-[13px] leading-normal text-muted">{{ item.entry.manifest?.description || 'No description.' }}</span>
            </span>
          </span>
          <span class="flex flex-wrap gap-1.5">
            <span v-for="[icon, label] in item.capabilities" :key="label" class="inline-flex h-6 items-center gap-1.25 rounded-[7px] border border-line bg-inset px-2.25 text-2xs font-medium text-muted">
              <Icon :name="icon" :size="12" />{{ label }}
            </span>
          </span>
          <span class="mt-auto flex items-center justify-between gap-3 border-t border-line pt-4">
            <span :id="`plugin-${item.entry.id}-status`" class="flex min-w-0 flex-wrap items-center gap-2.5">
              <span class="inline-flex h-5.5 items-center gap-1.5 rounded-full px-2.25 text-2xs font-semibold" :class="tones[item.status.tone]">
                <span class="size-1.75 rounded-full bg-current" />{{ item.status.label }}
              </span>
              <span v-if="item.effort" class="inline-flex h-5.5 items-center rounded-full px-2.25 text-2xs font-semibold" :class="item.effort.tone === 'warn' ? 'bg-warning-surface text-warning' : 'bg-soft text-accent'">
                {{ item.effort.label }}
              </span>
              <span v-if="item.requests" class="inline-flex h-5.5 items-center rounded-full bg-coral-soft px-2.25 text-2xs font-semibold text-danger">
                {{ item.requests }} request{{ item.requests > 1 ? 's' : '' }}
              </span>
              <span class="text-2xs text-muted">{{ item.meta }}</span>
            </span>
            <span
              class="inline-flex h-7.5 shrink-0 items-center gap-1 rounded-[9px] border px-2.75 text-xs font-semibold"
              :class="item.action === 'Manage' ? 'border-line' : 'border-transparent bg-brand text-on-brand'"
            >
              {{ item.action }}<Icon :name="ChevronRight" :size="14" />
            </span>
          </span>
        </component>
      </div>
    </section>

    <section class="mt-9" aria-labelledby="plugins-soon">
      <h2 id="plugins-soon" class="mb-3 text-base! font-bold!">
        Coming next
      </h2>
      <div class="grid grid-cols-3 gap-3 tablet:grid-cols-1">
        <div v-for="item in soon" :key="item.id" class="flex items-center gap-3 rounded-[18px] border border-dashed border-control p-4">
          <PluginMark :plugin="item.id" :size="38" />
          <span class="min-w-0">
            <span class="flex items-center gap-2 text-[13px] font-semibold">{{ item.name }}<span class="rounded-full bg-hover px-2 py-px text-2xs font-semibold text-muted">Soon</span></span>
            <span class="mt-0.5 block text-xs text-muted">{{ item.detail }}</span>
          </span>
        </div>
      </div>
    </section>

    <div class="lift relative mt-7 flex items-center gap-4 rounded-[18px] border border-line bg-surface px-5 py-4.5 text-ink">
      <span class="grid size-10 shrink-0 place-items-center rounded-xl bg-soft text-accent"><Icon :name="Puzzle" :size="20" /></span>
      <div class="min-w-0 flex-1">
        <div class="flex items-center gap-1">
          <a
            :href="guide"
            target="_blank"
            rel="noopener"
            class="text-[13px] font-semibold after:absolute after:inset-0 after:rounded-[18px]"
          >Write your own</a>
          <UiHelp class="z-1" about="Write your own" text="A plugin is a manifest.json or manifest.toml and a main.luau: its connection, forms, panels and commands. Start from the Discord or 1Password source." />
        </div>
        <p class="mt-0.5 text-xs text-muted">
          A manifest and a Luau file.
        </p>
      </div>
      <span class="inline-flex shrink-0 items-center gap-1 text-xs font-semibold text-accent phone:hidden" aria-hidden="true">Read the guide<Icon :name="ArrowUpRight" :size="13" /></span>
    </div>

    <PluginReview
      v-if="reviewing"
      :entry="reviewing"
      :capabilities="catalog.capabilities"
      @close="reviewing = undefined"
      @changed="reviewed(reviewing.id)"
    />

    <Modal v-if="installing" title="Install a plugin package" @close="!busy && (installing = false)">
      <form class="grid gap-5 px-6.5 py-6 phone:p-5" @submit.prevent="install">
        <UiAlert v-if="error">
          {{ error }}
        </UiAlert>
        <p class="text-xs leading-relaxed text-muted">
          Files or a whole folder. Inactive until you approve it.
        </p>
        <div class="relative">
          <label class="text-xs font-semibold">
            Package files
            <input
              type="file"
              multiple
              accept=".json,.toml,.luau"
              aria-label="Package files"
              @change="files = [...(($event.target as HTMLInputElement).files ?? [])]"
            >
          </label>
          <UiHelp about="Package files" text="Choose the package’s manifest.json or manifest.toml, main.luau and its other .luau files, or its whole folder. It is saved on this installation but stays inactive until you review and approve what it can do." corner />
        </div>
        <label class="text-xs font-semibold">
          Or the package folder
          <input
            type="file"
            webkitdirectory
            aria-label="Package folder"
            @change="files = [...(($event.target as HTMLInputElement).files ?? [])]"
          >
        </label>
        <ul v-if="files.length" class="grid gap-1 text-2xs text-muted">
          <li v-for="file in files" :key="packagePath(file)">
            {{ packagePath(file) }} · {{ Math.ceil(file.size / 1024) }} KB
          </li>
        </ul>
        <div class="flex justify-end gap-2.5">
          <UiButton :disabled="busy" @click="installing = false">
            Cancel
          </UiButton>
          <UiButton type="submit" variant="primary" :disabled="busy || files.length < 2">
            <Icon :name="Plus" :size="15" />Install
          </UiButton>
        </div>
      </form>
    </Modal>
  </div>
</template>
