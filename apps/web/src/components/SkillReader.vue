<script setup lang="ts">
import type { Skill, SkillFile } from '../../../../packages/contracts/contracts'
import type { SkillFileContent } from '../../../../packages/contracts/generated/typescript/SkillFileContent'
import type { IconName } from '../icons'
import type { SkillFileKind } from '../skill-bundle'
import {
  computed,
  nextTick,
  onBeforeUnmount,
  ref,
  watch,
} from 'vue'
import { exportSkillArchive } from '../../../../packages/contracts/generated/exportSkillArchive'
import { readSkillBundle } from '../../../../packages/contracts/generated/readSkillBundle'
import { readSkillFile } from '../../../../packages/contracts/generated/readSkillFile'
import {
  api,
  ApiError,
  listKnown,
  notify,
  recheckSkills,
  state,
} from '../api'
import {
  ArrowLeft,
  ArrowUpRight,
  BookOpen,
  Download,
  Eye,
  FileBox,
  FileImage,
  FileTerminal,
  FileText,
  Import,
  MoreHorizontal,
  Pencil,
  Trash2,
} from '../icons'
import {
  focusAndReveal,
  focusIsUnclaimed,
  plainLinkActivation,
  restoreUnclaimedFocus,
  useSteadyFocus,
} from '../navigation-focus'
import {
  dirname,
  downloadArchive,
  formatBytes,
  imageType,
  isMarkdown,
  joinPath,
  manifestParts,
  plural,
  saveBytes,
  shortVersion,
  skillFileKind,
  skillManifest,
} from '../skill-bundle'
import { agentsWithSkill, skillPlace } from '../skills'
import { iconButton } from '../ui'
import ActivityCode from './ActivityCode.vue'
import AgentAvatar from './AgentAvatar.vue'
import Icon from './Icon.vue'
import Markdown from './Markdown.vue'
import MenuButton from './MenuButton.vue'
import UiAlert from './UiAlert.vue'
import UiButton from './UiButton.vue'

// One skill as an agent reads it: where it works, who has it, its instructions and its files.
const props = defineProps<{
  skill: Skill
  /** Shown without its list: it leads back to it. */
  alone: boolean
  /** Changes when the skill was edited here. */
  version: number
}>()
defineEmits<{ edit: [], remove: [] }>()
const owner = computed(() => state.installationRole === 'owner')
const title = ref<HTMLElement>()
defineExpose({ focus: () => title.value?.focus({ preventScroll: true }) })

const files = ref<SkillFile[]>()
const filesError = ref('')
const selected = ref(skillManifest)
const contents = ref(new Map<string, SkillFileContent>())
// What the preceding revision had stays on screen until it is read again: the page keeps its place.
const older = ref(new Map<string, SkillFileContent>())
const fileError = ref('')
const downloading = ref(false)
const everyFile = ref(false)
// The images already asked for, of the revision being read, and those that did not come.
const met = new Set<string>()
const lost = ref(new Set<string>())
// Those the file on screen shows as loading.
const awaited = new Set<string>()
const page = ref<HTMLElement>()
let disposed = false
let reading = 0
let shownRevision: string | undefined
// The section a link named, until the file that has it is on screen.
let destination: { path: string, section: string } | undefined
onBeforeUnmount(() => {
  disposed = true
})

const file = computed(() => files.value?.find(item => item.path === selected.value))
const kind = computed(() => file.value ? skillFileKind(file.value) : 'manifest')
const content = computed(() => contents.value.get(selected.value) ?? older.value.get(selected.value))
// The library may be older than the file: the file wins as soon as it is read.
const current = computed(() => {
  const read = contents.value.get(skillManifest)
  return read?.encoding === 'utf-8' ? read.content : props.skill.content
})
const manifest = computed(() => manifestParts(current.value))
// The header of the page has the name and the description of a skill that works.
const fields = computed(() => manifest.value.fields.filter(([key]) => !(props.skill.valid && ['name', 'description'].includes(key))))
// Most skills repeat their name as the first heading of their instructions: the title of the page stands for it.
const ownTitle = computed(() => {
  const title = /^\s*# (.*)/.exec(manifest.value.body)?.[1]?.trim()
  return title?.toLowerCase().replace(/[\s_]+/g, '-') === props.skill.name ? title : undefined
})
const instructions = computed(() => ownTitle.value ? manifest.value.body.replace(/^\s*# .*/, '') : manifest.value.body)
const agents = computed(() => agentsWithSkill(state.agents, props.skill))
const summary = computed(() => {
  if (agents.value.length === state.agents.length)
    return 'Every agent has it'
  if (!agents.value.length)
    return 'No agent has it yet'
  const names = agents.value.map(agent => agent.name)
  return names.length > 3 ? `${names.slice(0, 2).join(', ')} and ${names.length - 2} more have it` : `${names.join(', ')} ${names.length === 1 ? 'has' : 'have'} it`
})

const kindIcons: Record<SkillFileKind, IconName> = {
  manifest: BookOpen,
  markdown: FileText,
  script: FileTerminal,
  image: FileImage,
  text: FileText,
  binary: FileBox,
}
const shownLimit = 24
const all = computed(() => files.value ?? [])
const listed = computed(() => everyFile.value ? all.value : all.value.filter((file, index) => index < shownLimit || file.path === selected.value))
const image = computed(() => {
  // A name is not enough: a pointer to a large file, for one, is text called logo.png.
  const type = kind.value === 'image' ? imageType(selected.value) : undefined
  return content.value && type ? dataUrl(type, content.value) : ''
})

function dataUrl(type: string, { content, encoding }: SkillFileContent) {
  return encoding === 'utf-8'
    ? `data:${type};charset=utf-8,${encodeURIComponent(content)}`
    : `data:${type};base64,${content}`
}

// The library learned of an edit: what was read of the instructions is older, even if they cannot be read again.
watch(() => props.skill.content, () => contents.value.delete(skillManifest), { flush: 'sync' })

async function loadFiles() {
  const request = ++reading
  filesError.value = ''
  try {
    const bundle = await readSkillBundle(api, { scope: props.skill.scope, name: props.skill.name })
    if (request !== reading || disposed)
      return

    const changed = bundle.revision !== shownRevision
    shownRevision = bundle.revision
    files.value = [...bundle.files].sort((a, b) => Number(b.path === skillManifest) - Number(a.path === skillManifest) || a.path.localeCompare(b.path))
    // Another revision may hold other contents under the same names; the same one leaves the page as it is being read.
    if (changed) {
      older.value = new Map([...older.value, ...contents.value])
      contents.value = new Map()
      met.clear()
      lost.value.clear()
    }

    if (!files.value.some(item => item.path === selected.value))
      selected.value = skillManifest
    void readFile()
    if (selected.value !== skillManifest)
      void readFile(skillManifest)
  }
  catch (e) {
    if (request === reading && !disposed)
      filesError.value = (e as Error).message
  }
}

async function readFile(path = selected.value) {
  const revision = contents.value
  const chosen = files.value?.find(item => item.path === path)
  if (path === selected.value)
    fileError.value = ''
  if (revision.has(path) || !chosen || skillFileKind(chosen) === 'binary')
    return

  try {
    const result = await readSkillFile(api, { scope: props.skill.scope, name: props.skill.name, path })
    // A reply for files read again since then would bring old contents back.
    if (disposed || contents.value !== revision)
      return

    revision.set(path, result)
    if (selected.value === path)
      fileError.value = ''
    // The library missed an edit made elsewhere: its description and its state may have changed too.
    if (path === skillManifest && result.content !== props.skill.content)
      recheckSkills().catch(() => {})
  }
  catch (e) {
    if (disposed || contents.value !== revision || revision.has(path))
      return

    older.value.delete(path)
    if (selected.value === path)
      fileError.value = (e as Error).message
  }
}

function choose(path: string) {
  destination = undefined
  selected.value = path
  void readFile()
}

const chips = ref<HTMLElement>()
const chip = (path: string) => chips.value?.querySelector<HTMLElement>(`[data-file="${CSS.escape(path)}"]`)

async function showAll() {
  const shown = new Set(listed.value.map(item => item.path))
  everyFile.value = true
  await nextTick()
  // The button leaves: the keyboard goes on with the first file it brought.
  const next = all.value.find(item => !shown.has(item.path))
  if (next)
    focusAndReveal(chip(next.path))
}

async function retryFile() {
  void readFile()
  await nextTick()
  restoreUnclaimedFocus(document, chip(selected.value) ?? title.value)
}

async function retryFiles() {
  void loadFiles()
  await nextTick()
  restoreUnclaimedFocus(document, title.value)
}

function decoded(address: string) {
  try {
    return decodeURIComponent(address)
  }
  catch {
    // It may really be written so.
    return address
  }
}

/** The file of the skill a relative address names, seen from the one being read. */
function fileNamed(href: string) {
  if (/^(?:[a-z][a-z\d+.-]*:|[/#])/i.test(href))
    return

  const target = decoded(href.replace(/[?#].*$/, ''))
  // From the folder of the skill itself: an address may leave it and come back by its name.
  const parts = [props.skill.name]
  let outside = false
  for (const part of joinPath(dirname(selected.value), target).split('/')) {
    if (part === '..')
      outside ||= parts.pop() === undefined
    else if (part && part !== '.')
      parts.push(part)
  }

  // Above the folder of the skill, or beside it, nothing here can be meant.
  outside ||= parts[0] !== props.skill.name
  return { target, path: outside ? target : parts.slice(1).join('/') }
}

/** The images a file shows are other files of the skill, read when they are met. */
function imageOf(source: string) {
  const named = fileNamed(source)
  const type = named && imageType(named.path)
  if (!named || !type)
    return

  const drawn = files.value?.find(item => item.path === named.path)
  if (files.value ? !drawn || skillFileKind(drawn) !== 'image' || lost.value.has(named.path) : filesError.value)
    return ''

  const read = contents.value.get(named.path)
  if (read)
    return dataUrl(type, read)

  // Not while the page is being drawn: what is read here draws it again.
  if (files.value && !met.has(named.path)) {
    met.add(named.path)
    queueMicrotask(() => void readImage(named.path))
  }

  awaited.add(named.path)
  const former = older.value.get(named.path)
  return former ? dataUrl(type, former) : null
}

async function readImage(path: string) {
  const revision = contents.value
  try {
    const result = await readSkillFile(api, { scope: props.skill.scope, name: props.skill.name, path })
    if (!disposed && contents.value === revision)
      revision.set(path, result)
  }
  catch {
    if (disposed || contents.value !== revision)
      return
    older.value.delete(path)
    if (awaited.has(path))
      lost.value.add(path)
    else
      met.delete(path)
  }
}

function forgetLost() {
  for (const path of lost.value)
    met.delete(path)
  lost.value.clear()
}

// Another file has its own images; this one asks for its own again when it comes back.
watch(selected, () => {
  awaited.clear()
  forgetLost()
}, { flush: 'sync' })

async function retryImages() {
  forgetLost()
  await nextTick()
  restoreUnclaimedFocus(document, chip(selected.value) ?? title.value)
}

const slug = (text: string) => text.trim().toLowerCase().replace(/[^\p{L}\p{N}\s_-]/gu, '').replace(/\s/g, '-')

function showSection(name: string) {
  if (!name) {
    focusAndReveal(title.value)
    return
  }

  const wanted = slug(name)
  // A place the author named comes first. Headings with the same words are told apart by a number: usage, usage-1, usage-2.
  const own = selected.value === skillManifest && ownTitle.value ? slug(ownTitle.value) : undefined
  const seen = new Map<string, number>(own ? [[own, 1]] : [])
  const named = [...page.value?.querySelectorAll<HTMLElement>('.markdown :is([id], a[name])') ?? []].find(item => [item.id, item.getAttribute('name')].includes(name))
  const heading = named ?? [...page.value?.querySelectorAll<HTMLElement>('.markdown :is(h1, h2, h3, h4, h5, h6)') ?? []].find((item) => {
    const words = slug(item.textContent)
    const count = seen.get(words) ?? 0
    seen.set(words, count + 1)
    return (count ? `${words}-${count}` : words) === wanted
  })
  // The first heading of the instructions is the title of the page, which is also its top.
  if (!heading && (wanted === 'top' || (selected.value === skillManifest && [own, props.skill.name].includes(wanted)))) {
    focusAndReveal(title.value)
    return
  }

  if (!heading) {
    notify(`There is no “${name}” section in ${selected.value}.`)
    return
  }

  heading.tabIndex = -1
  heading.focus({ preventScroll: true })
  heading.scrollIntoView({ block: 'start' })
}

async function reachSection() {
  if (destination?.path !== selected.value || !contents.value.has(selected.value))
    return
  const { section } = destination
  destination = undefined
  await nextTick()
  showSection(section)
}

watch(() => contents.value.get(selected.value), reachSection)

// An image that arrives draws the page again: the section or the link being read keeps the keyboard.
watch(() => [props.skill.content, contents.value, contents.value.size, lost.value.size], async () => {
  const held = document.activeElement
  if (!(held instanceof HTMLElement) || !held.closest('.markdown') || !page.value?.contains(held))
    return

  const alike = () => [...page.value?.querySelectorAll<HTMLElement>(held.tagName) ?? []].filter(item => item.textContent === held.textContent)
  const place = alike().indexOf(held)
  await nextTick()
  const kept = held.isConnected ? held : alike()[place]
  if (!focusIsUnclaimed(document))
    return

  if (kept && held.tabIndex < 0)
    kept.tabIndex = -1
  // What was edited out elsewhere leaves it on the file, without bringing the page back up.
  const next = kept ?? chip(selected.value) ?? title.value
  next?.focus({ preventScroll: true })
})

// Below the title, a file or a button that leaves after a change made elsewhere leaves the keyboard on what is shown.
useSteadyFocus(held => held.closest('[data-testid=skill-reader]') && !held.closest('header, .markdown')
  ? () => chip(selected.value) ?? title.value
  : undefined)

/** A link to a section of the file, or to another file of the skill, opens it here. */
async function followLink(event: MouseEvent) {
  const link = event.target instanceof Element ? event.target.closest('a') : null
  const href = link?.getAttribute('href')
  if (!href || !plainLinkActivation(event))
    return

  if (href.startsWith('#')) {
    event.preventDefault()
    showSection(decoded(href.slice(1)))
    return
  }

  const named = fileNamed(href)
  if (!named)
    return

  event.preventDefault()
  if (!files.value) {
    notify('The files of this skill are not listed yet.')
    return
  }

  const { target, path } = named
  if (files.value.some(item => item.path === path)) {
    const section = decoded(/#(.*)$/.exec(href)?.[1] ?? '')
    choose(path)
    // The link left with its page: the new one starts at its name, above.
    await nextTick()
    focusAndReveal(chip(path))
    if (section && isMarkdown(path)) {
      destination = { path, section }
      await reachSection()
    }

    return
  }

  // A folder has no page: the keyboard goes to its first file.
  const inside = files.value.find(item => item.path.startsWith(path && `${path}/`))
  if (!inside) {
    notify(`${target} is not in this skill.`)
    return
  }

  everyFile.value = true
  await nextTick()
  focusAndReveal(chip(inside.path))
}

async function download() {
  downloading.value = true
  // The menu that asked for it is closed.
  notify(`Preparing ${props.skill.name}.zip…`)
  try {
    const archive = await downloadArchive(async (offset, revision) => exportSkillArchive(api, {
      scope: props.skill.scope,
      name: props.skill.name,
      offset,
      revision,
    }))
    saveBytes(archive.bytes, archive.filename, 'application/zip')
    notify(`Downloaded ${archive.filename}`)
  }
  catch (e) {
    notify(e instanceof ApiError && e.status === 409 ? 'The skill changed during the download. Try again.' : `The download failed. ${(e as Error).message}`)
  }
  finally {
    downloading.value = false
  }
}

watch(() => [props.version, props.skill.content, props.skill.files, props.skill.bytes, props.skill.executables].join('\n'), loadFiles, { immediate: true })
const tag = 'inline-flex min-h-7 max-w-full items-center gap-1.5 rounded-[9px] bg-variant px-2.5 py-1 text-[13px] font-semibold text-ink'
</script>

<template>
  <article class="min-h-0 min-w-0 flex-1 overflow-y-auto overscroll-contain" :aria-label="skill.name" data-testid="skill-reader">
    <div class="mx-auto grid w-full max-w-200 grid-cols-1 content-start gap-5 px-9 pt-8 pb-12 tablet:px-6 phone:px-1! phone:pt-0!">
      <header class="grid min-w-0 grid-cols-1 gap-3">
        <RouterLink v-if="alone" to="/skills" class="-ml-1 inline-flex min-h-9 items-center gap-1.5 justify-self-start rounded-lg pr-2 text-[13px] font-semibold text-muted hover:text-ink focus-visible:outline-2 focus-visible:outline-accent phone:min-h-11">
          <Icon :name="ArrowLeft" :size="16" />All skills
        </RouterLink>
        <div class="flex min-w-0 flex-wrap items-start justify-between gap-x-4 gap-y-3">
          <component
            :is="alone ? 'h1' : 'h2'"
            ref="title"
            tabindex="-1"
            class="min-w-0 flex-1 basis-40 text-[26px]! leading-tight! font-bold! wrap-anywhere outline-none"
          >
            {{ skill.name }}
          </component>
          <div class="flex shrink-0 items-center gap-1.5">
            <UiButton :aria-label="owner ? `Edit ${skill.name}` : `View files of ${skill.name}`" @click="$emit('edit')">
              <Icon :name="owner ? Pencil : Eye" :size="15" />{{ owner ? 'Edit' : 'View files' }}
            </UiButton>
            <MenuButton :label="`More for ${skill.name}`" :trigger-class="[iconButton, 'size-10 phone:size-11']" :width="230">
              <template #trigger>
                <Icon :name="MoreHorizontal" :size="18" />
              </template>
              <template #default="{ select }">
                <button
                  type="button"
                  role="menuitem"
                  tabindex="-1"
                  class="menu-item"
                  :disabled="downloading"
                  @click="select(download)"
                >
                  <Icon :name="Download" :size="16" />{{ downloading ? 'Downloading…' : 'Download .zip' }}
                </button>
                <button
                  v-if="owner"
                  type="button"
                  role="menuitem"
                  tabindex="-1"
                  class="menu-item text-danger"
                  @click="select(() => $emit('remove'))"
                >
                  <Icon :name="Trash2" :size="16" />Delete {{ skill.name }}
                </button>
              </template>
            </MenuButton>
          </div>
        </div>
        <div class="flex min-w-0 flex-wrap items-center gap-2 text-[13px]">
          <span :class="tag"><span class="truncate">{{ skillPlace(skill.scope, state.projects) }}</span></span>
          <span v-if="skill.files" :class="tag">{{ plural(skill.files, 'file') }} · {{ formatBytes(skill.bytes) }}</span>
          <span v-if="skill.executables" :class="tag">{{ plural(skill.executables, 'script') }}</span>
          <component
            :is="skill.source.url ? 'a' : 'span'"
            v-if="skill.source"
            :class="tag"
            :href="skill.source.url ?? undefined"
            :target="skill.source.url ? '_blank' : undefined"
            :rel="skill.source.url ? 'noreferrer' : undefined"
            data-testid="skill-source"
          >
            <Icon :name="Import" :size="13" class="shrink-0" />
            <span class="truncate"><span class="sr-only">Imported from </span>{{ skill.source.label }}</span>
            <code class="shrink-0 text-xs font-medium text-muted">{{ shortVersion(skill.source.version) }}</code>
            <span v-if="skill.source.modified" class="shrink-0 text-warning">edited since</span>
            <Icon
              v-if="skill.source.url"
              :name="ArrowUpRight"
              :size="13"
              class="shrink-0 text-muted"
            />
          </component>
          <span v-if="owner && skill.valid && listKnown('agents') && state.agents.length" class="flex min-w-0 items-center gap-2 text-muted" data-testid="skill-agents">
            <span v-if="agents.length" class="flex shrink-0 gap-1" aria-hidden="true">
              <AgentAvatar
                v-for="agent in agents.slice(0, 4)"
                :key="agent.id"
                :name="agent.name"
                :identity="agent.id"
                :size="22"
                class="rounded-[7px]"
              />
            </span>
            <span class="min-w-0">{{ summary }}</span>
          </span>
        </div>
        <p v-if="skill.valid && skill.description" class="m-0! text-[15px]! leading-relaxed! text-muted wrap-anywhere">
          {{ skill.description }}
        </p>
      </header>

      <UiAlert v-if="!skill.valid">
        {{ skill.error || 'SKILL.md cannot be read.' }} Agents do not receive this skill until it is fixed.
      </UiAlert>
      <UiAlert v-if="filesError">
        <div class="flex flex-wrap items-center justify-between gap-2">
          <span>The files could not be listed. {{ filesError }}</span>
          <UiButton size="small" @click="retryFiles">
            Try again
          </UiButton>
        </div>
      </UiAlert>

      <div
        v-if="all.some(item => item.path !== skillManifest)"
        ref="chips"
        role="group"
        aria-label="Files"
        class="flex min-w-0 flex-wrap gap-1.5"
      >
        <button
          v-for="item in listed"
          :key="item.path"
          type="button"
          class="inline-flex min-h-8.5 max-w-full items-center gap-2 rounded-[11px] border px-3 text-[13px] font-medium focus-visible:outline-2 focus-visible:outline-offset-1 focus-visible:outline-accent phone:min-h-11"
          :class="selected === item.path ? 'border-accent bg-soft text-accent' : 'border-line bg-surface text-ink hover:bg-hover'"
          :aria-pressed="selected === item.path"
          :data-file="item.path"
          @click="choose(item.path)"
        >
          <Icon :name="kindIcons[skillFileKind(item)]" :size="15" class="shrink-0" />
          <span class="truncate">{{ item.path }}</span>
        </button>
        <button
          v-if="listed.length < all.length"
          type="button"
          class="min-h-8.5 rounded-[11px] px-3 text-[13px] font-semibold text-accent hover:bg-hover focus-visible:outline-2 focus-visible:outline-accent phone:min-h-11"
          @click="showAll"
        >
          Show all {{ all.length }} files
        </button>
      </div>

      <section
        ref="page"
        class="min-w-0 [&_.markdown]:text-[15px]! [&_.markdown>:first-child]:mt-0!"
        :aria-label="selected"
        @click="followLink"
      >
        <UiAlert v-if="fileError" :class="{ 'mb-5': selected === skillManifest }">
          <div class="flex flex-wrap items-center justify-between gap-2">
            <span>{{ selected }} could not be read. {{ fileError }}</span>
            <UiButton size="small" @click="retryFile">
              Try again
            </UiButton>
          </div>
        </UiAlert>
        <UiAlert v-if="lost.size" class="mb-5">
          <div class="flex flex-wrap items-center justify-between gap-2">
            <span>{{ lost.size === 1 ? 'An image' : `${lost.size} images` }} could not be read.</span>
            <UiButton size="small" @click="retryImages">
              Load {{ lost.size === 1 ? 'it' : 'them' }} again
            </UiButton>
          </div>
        </UiAlert>
        <template v-if="selected === skillManifest">
          <dl v-if="fields.length" class="m-0! mb-5 grid grid-cols-[auto_minmax(0,1fr)] gap-x-5 gap-y-2 rounded-[14px] border border-line bg-surface px-4 py-3.5 text-[13px]">
            <template v-for="[key, value] in fields" :key="key">
              <dt class="font-mono text-xs leading-5 text-muted">
                {{ key }}
              </dt><dd class="m-0 text-ink wrap-anywhere">
                {{ value }}
              </dd>
            </template>
          </dl>
          <Markdown v-if="instructions.trim()" :content="instructions" :resolve-image="imageOf" />
          <p v-else-if="current" class="text-sm text-muted">
            SKILL.md has no instructions yet.
          </p>
        </template>
        <p v-else-if="kind === 'binary'" class="text-sm text-muted">
          {{ selected }} is a binary file of {{ formatBytes(file?.size ?? 0) }}. Agents receive it as is.
        </p>
        <template v-else-if="!content">
          <p v-if="!fileError" role="status" class="text-sm text-muted">
            Loading {{ selected }}…
          </p>
        </template>
        <img
          v-else-if="image"
          :src="image"
          :alt="selected"
          class="max-h-[70dvh] max-w-full rounded-[14px] border border-line object-contain"
        >
        <Markdown v-else-if="isMarkdown(selected)" :content="content.content" :resolve-image="imageOf" />
        <ActivityCode
          v-else
          :key="selected"
          :code="content.content"
          :label="selected"
          :language="selected.split('.').pop()"
        />
      </section>
    </div>
  </article>
</template>
