<script setup lang="ts">
import type { Provider } from '../../../../packages/contracts/accounts'
import type { CodingAgentConfiguration } from '../../../../packages/contracts/generated/typescript/CodingAgentConfiguration'
import type { CodingAgentSetting } from '../../../../packages/contracts/generated/typescript/CodingAgentSetting'
import {
  computed,
  nextTick,
  onBeforeUnmount,
  onMounted,
  ref,
  watch,
} from 'vue'
import { useRoute } from 'vue-router'
import { providers } from '../../../../packages/contracts/accounts'
import { getCodingAgentConfiguration } from '../../../../packages/contracts/generated/getCodingAgentConfiguration'
import { previewCodingAgentConfiguration } from '../../../../packages/contracts/generated/previewCodingAgentConfiguration'
import { saveCodingAgentConfiguration } from '../../../../packages/contracts/generated/saveCodingAgentConfiguration'
import { analytics } from '../analytics'
import {
  api,
  ApiError,
  notify,
  refresh,
  state,
} from '../api'
import Icon from '../components/Icon.vue'
import Modal from '../components/Modal.vue'
import ProviderMark from '../components/ProviderMark.vue'
import UiAlert from '../components/UiAlert.vue'
import UiButton from '../components/UiButton.vue'
import UiHelp from '../components/UiHelp.vue'
import UiSegments from '../components/UiSegments.vue'
import { guardEditorNavigation, useDiscardNavigation } from '../discard-navigation'
import {
  ArrowLeft,
  Check,
  Code,
  RotateCcw,
  Search,
} from '../icons'
import { modelCatalogs } from '../models'
import { focusIsUnclaimed, useBusyFocus } from '../navigation-focus'
import { useSaveShortcut } from '../shortcuts'

const route = useRoute()
const provider = computed(() => route.params.provider as Provider)
const agentId = computed(() => typeof route.params.id === 'string' ? route.params.id : null)
const current = ref<CodingAgentConfiguration>()
const document = ref('')
const saved = ref('')
const mode = ref<'form' | 'text'>('form')
const loading = ref(false)
const busy = ref(false)
const checking = ref(false)
// The last check answered that the values cannot be used, rather than failing or finding a newer configuration.
const refused = ref(false)
const error = ref('')
const validation = ref('')
const fieldErrors = ref<Record<string, string>>({})
const fieldError = computed(() => Object.values(fieldErrors.value).join(' '))
const fieldDrafts = ref<Record<string, string>>({})
const pending = new Map<string, string>()
const inheritedResets = ref(new Set<string>())
const conflict = ref(false)
const search = ref('')
const { pendingLeave, confirmLeave, resolveLeave } = useDiscardNavigation()
const editor = ref<HTMLElement>()
const saveBar = ref<HTMLElement>()
const actionsBesideScroll = ref(false)
let enoughRoom: MediaQueryList | undefined
let editorFrame: HTMLElement | null = null
let layoutObserver: ResizeObserver | undefined
let editorFocusObserver: AbortController | undefined

interface NativeEditorViewport {
  control: HTMLTextAreaElement
  top: number
  height: number
  width: number
  paddingTop: number
  lineHeight: number
  scrollTop: number
  scrollLeft: number
  selection: number
  contents: string
  caret: { line: number, left?: number }
}

let editorViewport: {
  width: number
  height: number
  contentHeight: number
  scrollTop: number
  visibleFocus: HTMLElement | undefined
  nativeEditor?: NativeEditorViewport
} | undefined
let inlineFocusScroll: {
  group: HTMLElement
  before: number
  after: number
  observation: AbortController
} | undefined
let generation = 0
let timer: ReturnType<typeof setTimeout> | undefined
let replacing = false
// The last check was of a reset: checking again resets again.
let resetting = false
const dirty = computed(() => document.value !== saved.value || !!fieldError.value || Object.keys(fieldDrafts.value).length > 0 || inheritedResets.value.size > 0)
// The bar is dark while something waits to be saved, as on the other editors.
const barButton = 'min-h-9 rounded-[13px] px-3.5 text-[13px] font-semibold hover:bg-canvas/15 focus-visible:outline-2 focus-visible:outline-canvas disabled:opacity-50 phone:min-h-11'
const barPrimary = 'min-h-9 rounded-[13px] bg-canvas px-4 text-[13px] font-semibold text-ink hover:bg-canvas/90 focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-canvas disabled:opacity-50 phone:min-h-11'
const status = computed(() => {
  if (!dirty.value)
    return 'All changes saved'
  const invalid = Object.keys(fieldErrors.value).some(path => path !== '$native')
  return invalid || (refused.value && (validation.value || fieldError.value)) ? 'Unsaved changes, to fix first' : 'Unsaved changes'
})
const back = computed(() => agentId.value ? `/agents/${agentId.value}?section=model` : '/settings/installation')
const backLabel = computed(() => agentId.value ? 'Back to agent' : 'Back to installation settings')
const target = computed(() => agentId.value ? current.value?.agentName || 'This agent' : 'Installation defaults')

function matchesName(field: CodingAgentSetting) {
  return `${field.label} ${field.path}`.toLowerCase().includes(search.value.toLowerCase())
}

function matchesDescriptionOnly(field: CodingAgentSetting) {
  return !matchesName(field) && field.description.toLowerCase().includes(search.value.toLowerCase())
}

const groups = computed(() => {
  const groups = new Map<string, CodingAgentSetting[]>()
  for (const field of current.value?.settings ?? []) {
    if (search.value && !matchesName(field) && !matchesDescriptionOnly(field))
      continue
    const rows = groups.get(field.group) ?? []
    rows.push(field)
    groups.set(field.group, rows)
  }

  return [...groups]
})
const customCount = computed(() => current.value?.customizedPaths.length ?? 0)

// A dropped connection has no words of its own.
const reason = (e: unknown) => (e as Error).message || 'The installation did not answer.'

function input(changes: { path: string, value: string }[] = [], reset = false) {
  return {
    provider: provider.value,
    agentId: agentId.value,
    revision: current.value!.revision,
    document: document.value,
    changes,
    inheritPaths: [...inheritedResets.value],
    reset,
  }
}

async function load() {
  if (state.installationRole !== 'owner')
    return
  const request = ++generation
  clearTimeout(timer)
  // The check of what is being replaced has nothing left to say, unless it stays.
  const interrupted = checking.value
  checking.value = false
  loading.value = true
  error.value = ''
  try {
    const result = await getCodingAgentConfiguration(api, { provider: provider.value, agentId: agentId.value })
    if (request !== generation)
      return
    current.value = result
    replacing = true
    document.value = result.document
    saved.value = result.document
    replacing = false
    validation.value = ''
    fieldErrors.value = {}
    fieldDrafts.value = {}
    pending.clear()
    inheritedResets.value.clear()
    resetting = false
    conflict.value = false
  }
  catch (e) {
    if (request === generation) {
      error.value = reason(e)
      loading.value = false
      if (interrupted)
        await preview([], resetting)
    }
  }
  finally {
    if (request === generation)
      loading.value = false
  }
}

async function preview(changes: { path: string, value: string }[] = [], reset = false) {
  if (!current.value || busy.value)
    return
  clearTimeout(timer)
  for (const change of changes) {
    pending.set(change.path, change.value)
    if (change.value === 'null')
      inheritedResets.value.add(change.path)
    else
      inheritedResets.value.delete(change.path)
  }

  const request = ++generation
  checking.value = true
  resetting = reset
  const fromForm = !reset && pending.size > 0
  const submitted = reset ? new Map<string, string>() : new Map(pending)
  try {
    const result = await previewCodingAgentConfiguration(api, input([...submitted].map(([path, value]) => ({ path, value })), reset))
    if (request !== generation)
      return
    current.value = result
    replacing = true
    document.value = result.document
    replacing = false
    validation.value = ''
    resetting = false
    if (reset) {
      fieldDrafts.value = {}
      fieldErrors.value = {}
      pending.clear()
    }

    for (const path of submitted.keys()) {
      delete fieldDrafts.value[path]
      pending.delete(path)
    }

    delete fieldErrors.value.$native
    for (const path of result.customizedPaths)
      inheritedResets.value.delete(path)
  }
  catch (e) {
    if (request === generation) {
      refused.value = e instanceof ApiError && [400, 413, 422].includes(e.status)
      conflict.value ||= e instanceof ApiError && e.status === 409
      if (fromForm)
        fieldErrors.value.$native = reason(e)
      else
        validation.value = reason(e)
    }
  }
  finally {
    if (request === generation)
      checking.value = false
  }
}

watch(document, () => {
  if (replacing || loading.value)
    return
  resetting = false
  fieldDrafts.value = {}
  fieldErrors.value = {}
  pending.clear()
  clearTimeout(timer)
  checking.value = true
  ++generation
  timer = setTimeout(() => void preview(), 350)
}, { flush: 'sync' })

function value(field: CodingAgentSetting) {
  if (Object.hasOwn(fieldDrafts.value, field.path))
    return fieldDrafts.value[field.path]
  return field.value === null ? '' : JSON.parse(field.value)
}

function change(field: CodingAgentSetting, event: Event) {
  const entered = (event.target as HTMLInputElement).value
  fieldDrafts.value[field.path] = entered
  resetting = false
  if (entered === '' && agentId.value && !field.inherited)
    inheritedResets.value.add(field.path)
  else if (entered !== '')
    inheritedResets.value.delete(field.path)

  clearTimeout(timer)
  ++generation
  let chosen: unknown = entered === '' ? null : entered
  if (entered !== '' && field.kind === 'integer') {
    const number = Number(entered)
    if (!Number.isSafeInteger(number) || number <= 0) {
      fieldErrors.value[field.path] = `${field.label}: enter a positive whole number.`
      pending.delete(field.path)
      checking.value = false
      return
    }

    chosen = number
  }

  if (entered !== '' && field.kind === 'boolean')
    chosen = entered === 'true'
  delete fieldErrors.value[field.path]
  delete fieldErrors.value.$native
  pending.set(field.path, JSON.stringify(chosen))
  checking.value = true
  timer = setTimeout(() => void preview(), 350)
}

async function save() {
  if (!dirty.value || loading.value || checking.value || validation.value || fieldError.value || busy.value)
    return
  busy.value = true
  error.value = ''
  try {
    const result = await saveCodingAgentConfiguration(api, input())
    current.value = result
    replacing = true
    document.value = result.document
    saved.value = result.document
    replacing = false
    conflict.value = false
    inheritedResets.value.clear()
    analytics.track('coding_agent_config_saved', {
      provider: result.provider,
      scope: agentId.value ? 'agent' : 'installation',
    })
    notify('Coding agent configuration saved')
    await Promise.all([refresh(), modelCatalogs[result.provider].refresh()])
  }
  catch (e) {
    error.value = reason(e)
    conflict.value = error.value.includes('changed')
  }
  finally {
    busy.value = false
  }
}

/** Reads the saved values again. The actions leave the page meanwhile: the keyboard comes back to them. */
async function reload() {
  const held = window.document.activeElement
  await load()
  await nextTick()
  if (held !== window.document.body && focusIsUnclaimed(window.document))
    saveBar.value?.focus({ preventScroll: true })
}

async function checkAgain() {
  await preview([], resetting)
  await nextTick()
  if (focusIsUnclaimed(window.document))
    saveBar.value?.focus({ preventScroll: true })
}

function resetAll() {
  for (const path of current.value?.customizedPaths ?? [])
    inheritedResets.value.add(path)
  void preview([], true)
}

useSaveShortcut(() => dirty.value, save)
// Once saved, the button has nothing left to do: the actions as a whole keep the keyboard.
useBusyFocus(() => busy.value, () => saveBar.value)
guardEditorNavigation(() => dirty.value, confirmLeave, 'id', 'provider')
watch(() => [provider.value, agentId.value], load, { immediate: true })

function focusActionGroup(event: MouseEvent) {
  // Keep the click's Tab origin when the group moves between scrollports.
  if (event.target instanceof Element && !event.target.closest('button'))
    saveBar.value?.focus({ preventScroll: true })
}

function actionsFit(group = saveBar.value) {
  const frame = editorFrame
  if (!enoughRoom?.matches || !group || !frame)
    return false

  // Keep the full height of a standard configuration input available above the actions.
  const fieldHeight = 3 * Number.parseFloat(getComputedStyle(frame.ownerDocument.documentElement).fontSize)
  const margin = Number.parseFloat(getComputedStyle(group).marginBottom)
  return frame.getBoundingClientRect().height - group.getBoundingClientRect().height - margin >= fieldHeight
}

function takeInlineFocusScroll() {
  const saved = inlineFocusScroll
  inlineFocusScroll = undefined
  saved?.observation.abort()
  return saved
}

function atScrollPosition(scrollport: Element, position: number) {
  // The viewport can clamp scrollTop before the action row changes sides.
  return Math.abs(scrollport.scrollTop - Math.min(position, scrollport.scrollHeight - scrollport.clientHeight)) < 1
}

function editorFocusVisible(scrollport: Element, control: HTMLElement, visibility: 'center' | 'whole') {
  const top = scrollport.getBoundingClientRect().top + scrollport.clientTop
  const bottom = top + scrollport.clientHeight
  const bounds = control.getBoundingClientRect()
  if (visibility === 'whole' && bounds.height <= scrollport.clientHeight)
    return bounds.top >= top && bounds.bottom <= bottom

  if (control instanceof HTMLTextAreaElement) {
    // Multiline editors can be usable even when their midpoint is outside the scrollport.
    const visibleHeight = Math.min(bounds.bottom, bottom) - Math.max(bounds.top, top)
    const lineHeight = Number.parseFloat(getComputedStyle(control).lineHeight) || 1
    return visibleHeight > 0 && visibleHeight >= Math.min(lineHeight, bounds.height, scrollport.clientHeight)
  }

  const center = bounds.top + bounds.height / 2
  return center >= top && center < bottom
}

function nativeCaretLeft(control: HTMLTextAreaElement, style: CSSStyleDeclaration, start: number, selection: number) {
  const contents = control.value
  const end = contents.indexOf('\n', selection)
  const line = contents.slice(start, end === -1 ? contents.length : end)
  const padding = Number.parseFloat(style.paddingLeft)
  if (!line)
    return padding

  // Measure the position in the unwrapped line with the editor's font and tabs.
  const ownerDocument = control.ownerDocument
  const ruler = ownerDocument.createElement('span')
  Object.assign(ruler.style, {
    position: 'fixed',
    top: '0',
    left: '0',
    width: 'max-content',
    visibility: 'hidden',
    pointerEvents: 'none',
    whiteSpace: 'pre',
    font: style.font,
    direction: style.direction,
    unicodeBidi: style.unicodeBidi,
    letterSpacing: style.letterSpacing,
    wordSpacing: style.wordSpacing,
    tabSize: style.tabSize,
  })
  const text = ownerDocument.createTextNode(line)
  ruler.append(text)
  ownerDocument.body.append(ruler)
  try {
    const range = ownerDocument.createRange()
    range.setStart(text, selection - start)
    range.collapse(true)
    return padding + range.getBoundingClientRect().left - ruler.getBoundingClientRect().left
  }
  finally {
    ruler.remove()
  }
}

function nativeEditorViewport(scrollport: Element, control?: HTMLElement, previous?: NativeEditorViewport): NativeEditorViewport | undefined {
  if (!(control instanceof HTMLTextAreaElement) || control.wrap !== 'off')
    return

  const style = getComputedStyle(control)
  const lineHeight = Number.parseFloat(style.lineHeight)
  if (!Number.isFinite(lineHeight))
    return

  const scrollportTop = scrollport.getBoundingClientRect().top + scrollport.clientTop
  const controlTop = control.getBoundingClientRect().top + control.clientTop
  const selection = control.selectionDirection === 'backward' ? control.selectionStart : control.selectionEnd
  const contents = control.value
  const horizontalOverflow = control.scrollWidth > control.clientWidth
  let caret = previous?.control === control && previous.selection === selection && previous.contents === contents
    ? previous.caret
    : undefined
  if (!caret || (horizontalOverflow && caret.left === undefined)) {
    const precedingLines = contents.slice(0, selection).split('\n')
    const line = precedingLines.length - 1
    const start = selection - precedingLines[line]!.length
    caret = {
      line,
      left: horizontalOverflow ? nativeCaretLeft(control, style, start, selection) : undefined,
    }
  }

  return {
    control,
    top: controlTop - scrollportTop,
    height: control.clientHeight,
    width: control.clientWidth,
    paddingTop: Number.parseFloat(style.paddingTop),
    lineHeight,
    scrollTop: control.scrollTop,
    scrollLeft: control.scrollLeft,
    selection,
    contents,
    caret,
  }
}

function nativeEditorCaret(viewport: NativeEditorViewport, caret = viewport.caret) {
  if (caret.left !== undefined) {
    const left = caret.left - viewport.scrollLeft
    if (left < 0 || left >= viewport.width)
      return
  }

  const top = viewport.top + viewport.paddingTop + caret.line * viewport.lineHeight - viewport.scrollTop
  const center = top + viewport.lineHeight / 2
  if (center < viewport.top || center >= viewport.top + viewport.height)
    return

  return { top, center, bottom: top + viewport.lineHeight }
}

function nativeCaretInViewport(viewport: NativeEditorViewport, height: number, caret = viewport.caret) {
  const position = nativeEditorCaret(viewport, caret)
  return position !== undefined && position.center >= 0 && position.center < height
}

function keepNativeEditorCaretVisible(scrollport: Element, current: NativeEditorViewport) {
  const caret = nativeEditorCaret(current)
  if (!caret)
    return

  // The caret is already within the native textarea's own scroll area.
  // Reveal it by moving only the surrounding page.
  const height = scrollport.clientHeight
  const offset = caret.top < 0 ? caret.top : Math.max(0, caret.bottom - height)
  if (offset)
    scrollport.scrollTop += offset
}

function trackEditorFocus(scrollport: Element, layoutObserved: boolean) {
  const { clientWidth: width, clientHeight: height } = scrollport
  const contentHeight = editor.value?.offsetHeight ?? 0
  const previous = editorViewport
  const layoutChanged = previous && (previous.width !== width || previous.height !== height || previous.contentHeight !== contentHeight)
  // Focus and scroll notifications can arrive before ResizeObserver reports reflow.
  if (layoutChanged && !layoutObserved)
    return

  const active = scrollport.ownerDocument.activeElement
  const focused = active instanceof HTMLElement && active !== saveBar.value && scrollport.contains(active)
    ? active
    : undefined
  let nativeEditor = nativeEditorViewport(scrollport, focused, previous?.nativeEditor)
  const wasVisible = nativeEditor
    ? previous?.nativeEditor?.control === nativeEditor.control
    && nativeCaretInViewport(previous.nativeEditor, previous.height, nativeEditor.caret)
    : previous?.visibleFocus === focused
  // A direct scroll can already have moved the control before its scroll event arrives.
  if (layoutChanged && focused && wasVisible && atScrollPosition(scrollport, previous.scrollTop)) {
    const before = scrollport.scrollTop
    const visibility = focused instanceof HTMLTextAreaElement ? 'center' : 'whole'
    if (nativeEditor)
      keepNativeEditorCaretVisible(scrollport, nativeEditor)
    else if (!editorFocusVisible(scrollport, focused, visibility))
      focused.scrollIntoView({ block: 'nearest', inline: 'nearest', behavior: 'instant' })
    if (inlineFocusScroll?.group.contains(focused))
      inlineFocusScroll.after = scrollport.scrollTop
    if (before !== scrollport.scrollTop)
      nativeEditor = nativeEditorViewport(scrollport, focused, nativeEditor)
  }

  // A clipped edge can leave a control usable, but a raw editor can be visible
  // while the reader has deliberately scrolled away from its active line.
  const isVisible = focused && (nativeEditor
    ? nativeCaretInViewport(nativeEditor, height)
    : editorFocusVisible(scrollport, focused, 'center'))
  scrollport.toggleAttribute('data-configuration-visible-focus', !!isVisible)
  editorViewport = {
    width,
    height,
    contentHeight,
    scrollTop: scrollport.scrollTop,
    visibleFocus: isVisible ? focused : undefined,
    nativeEditor,
  }
}

function updateActionsLayout() {
  const group = saveBar.value
  const scrollport = editor.value?.closest('.page')
  if (scrollport)
    trackEditorFocus(scrollport, true)
  const beside = actionsFit(group)
  if (beside === actionsBesideScroll.value)
    return

  const previouslyFocused = group?.ownerDocument.activeElement
  const before = scrollport?.scrollTop
  const inlineScroll = takeInlineFocusScroll()
  actionsBesideScroll.value = beside
  if (!group || !(previouslyFocused instanceof HTMLElement) || !group.contains(previouslyFocused))
    return

  const restoreReadingPosition = beside && scrollport
    && inlineScroll?.group === group && atScrollPosition(scrollport, inlineScroll.after)

  void nextTick(() => {
    if (actionsBesideScroll.value !== beside || !saveBar.value?.contains(previouslyFocused))
      return
    const { activeElement, body } = previouslyFocused.ownerDocument
    if (activeElement !== body && activeElement !== previouslyFocused)
      return

    previouslyFocused.focus({ preventScroll: true })
    if (previouslyFocused === group || !scrollport || before === undefined)
      return
    if (!beside) {
      previouslyFocused.scrollIntoView({ block: 'nearest', inline: 'nearest', behavior: 'instant' })
      const observation = new AbortController()
      const position = {
        group,
        before,
        after: scrollport.scrollTop,
        observation,
      }
      inlineFocusScroll = position
      group.addEventListener('focusin', (event) => {
        const action = event.target
        if (!(action instanceof HTMLElement) || action === group)
          return
        // Wrapped actions may need to scroll into view during keyboard navigation.
        // Measure the position immediately, including when native focus scrolls later.
        action.scrollIntoView({ block: 'nearest', inline: 'nearest', behavior: 'instant' })
        position.after = scrollport.scrollTop
      }, { signal: observation.signal })
      // Remember the reader's new position separately from later focus scrolling.
      scrollport.addEventListener('scroll', () => {
        if (!actionsFit() && !atScrollPosition(scrollport, position.after)) {
          position.before = scrollport.scrollTop
          position.after = scrollport.scrollTop
        }
      }, { passive: true, signal: observation.signal })
    }
    else if (restoreReadingPosition) {
      scrollport.scrollTop = inlineScroll.before
    }
  })
}

watch(saveBar, (bar, previous) => {
  if (previous)
    layoutObserver?.unobserve(previous)
  if (bar)
    layoutObserver?.observe(bar)
  updateActionsLayout()
}, { flush: 'post' })

onMounted(() => {
  editorFrame = editor.value?.closest('main') ?? null
  const scrollport = editor.value?.closest('.page')
  enoughRoom = window.matchMedia('(min-height: 12rem)')
  layoutObserver = new ResizeObserver(updateActionsLayout)
  if (editor.value)
    layoutObserver.observe(editor.value)
  if (editorFrame)
    layoutObserver.observe(editorFrame)
  if (scrollport) {
    layoutObserver.observe(scrollport)
    editorFocusObserver = new AbortController()
    const track = () => trackEditorFocus(scrollport, false)
    const trackSelection = () => {
      if (scrollport.ownerDocument.activeElement instanceof HTMLTextAreaElement)
        track()
    }

    const { signal } = editorFocusObserver
    scrollport.addEventListener('focusin', track, { signal })
    scrollport.addEventListener('scroll', track, { capture: true, passive: true, signal })
    scrollport.addEventListener('input', trackSelection, { signal })
    scrollport.addEventListener('pointerup', trackSelection, { passive: true, signal })
    scrollport.ownerDocument.addEventListener('selectionchange', trackSelection, { capture: true, signal })
  }

  if (saveBar.value)
    layoutObserver.observe(saveBar.value)
  updateActionsLayout()
  enoughRoom.addEventListener('change', updateActionsLayout)
})
onBeforeUnmount(() => {
  ++generation
  clearTimeout(timer)
  takeInlineFocusScroll()
  editorFocusObserver?.abort()
  editor.value?.closest('.page')?.removeAttribute('data-configuration-visible-focus')
  layoutObserver?.disconnect()
  enoughRoom?.removeEventListener('change', updateActionsLayout)
})
</script>

<template>
  <div ref="editor" class="mx-auto w-full max-w-5xl pb-24">
    <RouterLink :to="back" class="mb-4 inline-flex min-h-11 items-center gap-2 text-[13.5px] font-medium text-muted hover:text-ink">
      <Icon :name="ArrowLeft" :size="16" />{{ backLabel }}
    </RouterLink>
    <header class="mb-7 flex items-center gap-4 phone:items-start">
      <ProviderMark :provider="provider" :size="56" />
      <div class="min-w-0 [overflow-wrap:anywhere]">
        <h1>{{ providers[provider]?.label }} configuration</h1>
        <div class="mt-1.5 flex min-w-0 items-center gap-1">
          <p class="text-sm! leading-relaxed font-semibold text-ink">
            {{ target }}
          </p>
          <UiHelp
            :about="target"
            :text="agentId ? 'What you personalize here is for this agent; the rest follows the installation.' : 'Agents inherit these values. Each one can personalize its own.'"
          />
        </div>
      </div>
    </header>
    <UiAlert v-if="state.installationRole !== 'owner'">
      Only the installation owner can edit coding agent configuration.
    </UiAlert>
    <template v-else>
      <UiAlert v-if="error" class="mb-5">
        {{ error }}
        <UiButton
          v-if="!current || conflict"
          size="small"
          class="mt-3"
          @click="reload"
        >
          {{ conflict ? 'Reload latest configuration' : 'Try again' }}
        </UiButton>
      </UiAlert>
      <p v-if="loading" role="status" class="py-12 text-sm text-muted">
        Loading configuration…
      </p>
      <template v-else-if="current">
        <div class="mb-5 flex flex-wrap items-center gap-x-4 gap-y-3">
          <UiSegments
            v-model="mode"
            label="Configuration editor"
            :options="[{ value: 'form', label: 'Settings' }, { value: 'text', label: current.filename, icon: Code }]"
            compact
            :disabled="checking"
          />
          <span class="flex-1 text-[13px] text-muted">{{ agentId ? `${customCount} personalized ${customCount === 1 ? 'setting' : 'settings'}` : 'Shared by this installation' }}</span>
          <UiButton size="small" :disabled="busy || checking || !customCount || customCount > 1000" @click="resetAll">
            {{ agentId ? 'Reset all customizations' : 'Restore engine defaults' }}
          </UiButton>
        </div>
        <div v-if="validation || fieldError" class="mb-5">
          <UiAlert>
            <div class="flex flex-wrap items-center justify-between gap-2">
              <span>{{ fieldError || validation }} <template v-if="mode === 'form' && validation && refused">Open the text editor to correct the document.</template></span>
              <UiButton v-if="conflict && !error" size="small" @click="reload">
                Reload latest configuration
              </UiButton>
              <UiButton
                v-else-if="!conflict && !refused && (validation || fieldErrors.$native)"
                size="small"
                :disabled="checking"
                @click="checkAgain"
              >
                Check again
              </UiButton>
            </div>
          </UiAlert>
        </div>
        <template v-if="mode === 'form'">
          <label class="relative mb-7 block max-w-105"><Icon :name="Search" :size="16" class="pointer-events-none absolute top-1/2 left-3.5 -translate-y-1/2 text-subtle" /><input
            v-model="search"
            type="search"
            class="pl-10!"
            placeholder="Find a setting…"
            aria-label="Find a setting"
          ></label>
          <div v-if="!groups.length" class="rounded-[20px] border border-dashed border-control p-8 text-center text-sm text-muted">
            No matching settings. The text editor also supports advanced native options.
          </div>
          <section v-for="[group, fields] in groups" :key="group" class="@container mb-8">
            <h2 class="mb-3 text-base! font-bold!">
              {{ group }}
            </h2>
            <div class="overflow-hidden rounded-[20px] border border-line bg-surface">
              <div v-for="field in fields" :key="field.path" class="grid grid-cols-1 gap-3 border-b border-line px-4 py-5 last:border-0 @min-[520px]:grid-cols-[minmax(0,1fr)_minmax(180px,260px)] @min-[520px]:gap-6 @min-[520px]:px-6">
                <div>
                  <div class="flex min-w-0 items-center gap-1">
                    <label :for="`native-${field.path}`" class="text-sm font-semibold text-ink">{{ field.label }}</label>
                    <UiHelp v-if="field.description" :about="field.label" :text="field.description" />
                  </div>
                  <!-- A search can match only the explanation: the result then says why it is there. -->
                  <p v-if="matchesDescriptionOnly(field)" class="mt-1.5 text-xs leading-relaxed text-muted">
                    {{ field.description }}
                  </p>
                  <p v-else-if="field.path === '/enableTerminalSandbox'" class="mt-1.5 text-xs leading-relaxed text-muted">
                    Not a network or workspace boundary.
                  </p>
                  <span v-if="agentId" class="mt-2 inline-flex items-center gap-1.5 text-xs font-medium" :class="field.inherited ? 'text-muted' : 'text-accent'"><span v-if="!field.inherited" class="size-1.5 rounded-full bg-current" />{{ field.inherited ? 'Inherited' : 'Personalized for this agent' }}</span>
                </div>
                <div class="min-w-0 self-center">
                  <select
                    v-if="field.kind === 'select' || field.kind === 'boolean'"
                    :id="`native-${field.path}`"
                    :value="String(value(field))"
                    :disabled="busy || !!validation"
                    @change="change(field, $event)"
                  >
                    <option value="">
                      {{ agentId ? 'Follow installation' : 'Automatic' }}
                    </option>
                    <template v-if="field.kind === 'boolean'">
                      <option value="true">
                        Enabled
                      </option><option value="false">
                        Disabled
                      </option>
                    </template>
                    <option v-for="choice in field.choices" :key="choice" :value="choice">
                      {{ choice }}
                    </option>
                  </select>
                  <textarea
                    v-else-if="field.path === '/developer_instructions'"
                    :id="`native-${field.path}`"
                    :value="value(field)"
                    :disabled="busy || !!validation"
                    rows="4"
                    @input="change(field, $event)"
                  />
                  <input
                    v-else
                    :id="`native-${field.path}`"
                    :type="field.kind === 'integer' ? 'number' : 'text'"
                    :min="field.kind === 'integer' ? 1 : undefined"
                    :step="field.kind === 'integer' ? 1 : undefined"
                    :value="value(field)"
                    :placeholder="agentId && field.inherited ? 'Follow installation' : 'Engine default'"
                    :disabled="busy || !!validation"
                    @input="change(field, $event)"
                  >
                  <button
                    v-if="agentId ? !field.inherited : field.value !== null"
                    type="button"
                    class="mt-1.5 inline-flex min-h-8 items-center gap-1.5 text-xs text-muted hover:text-accent disabled:opacity-50 phone:min-h-11"
                    :disabled="busy || checking"
                    @click="preview([{ path: field.path, value: 'null' }])"
                  >
                    <Icon :name="RotateCcw" :size="12" />{{ agentId ? 'Use installation value' : 'Use engine default' }}
                  </button>
                </div>
              </div>
            </div>
          </section>
          <button
            type="button"
            class="inline-flex min-h-11 items-center gap-2 text-sm font-medium text-accent disabled:opacity-50"
            :disabled="checking || busy"
            @click="mode = 'text'"
          >
            <Icon :name="Code" :size="17" />Edit advanced native options
          </button>
        </template>
        <div v-else class="overflow-hidden rounded-[20px] border border-line bg-surface">
          <div class="flex flex-wrap items-center justify-between gap-2 border-b border-line px-5 py-3">
            <span class="font-mono text-xs font-semibold">{{ current.filename }}</span><span class="flex items-center gap-1 text-xs text-muted">{{ agentId ? 'Effective configuration' : 'Native configuration' }}<UiHelp v-if="agentId" about="Effective configuration" text="Effective configuration, including inherited values." /></span>
          </div>
          <textarea
            v-model="document"
            aria-label="Native configuration"
            class="block min-h-[420px] w-full resize-y rounded-none border-0 bg-transparent p-5 font-mono text-xs leading-6 outline-none phone:min-h-[360px]"
            spellcheck="false"
            autocapitalize="off"
            autocomplete="off"
            autocorrect="off"
            wrap="off"
            :disabled="busy"
          />
          <div class="border-t border-line px-5 py-3 text-xs text-muted" role="status">
            {{ checking ? 'Checking configuration…' : validation ? refused ? 'Correct the document before saving.' : 'The document has not been checked yet.' : 'Document checked. Advanced native options are preserved when switching editors.' }}
          </div>
        </div>
        <details class="mt-8 rounded-[20px] border border-line bg-surface px-6 py-4 text-[13px] phone:px-4">
          <summary class="cursor-pointer text-sm font-semibold phone:-my-3 phone:py-3">
            Managed by Cairn
          </summary>
          <p class="mt-3 leading-relaxed text-muted">
            These settings remain controlled by Cairn. Credentials and temporary run tokens are never shown in this editor.
          </p>
          <dl class="mt-4 grid grid-cols-1 gap-3 [overflow-wrap:anywhere]">
            <div v-for="item in current.managed" :key="item.path">
              <dt class="font-mono text-xs">
                {{ item.path }}
              </dt><dd class="mt-1 leading-relaxed text-muted">
                {{ item.reason }}
              </dd>
            </div>
          </dl>
        </details>
        <div v-if="current.notices.length" class="mt-6 flex min-w-0 items-center gap-1 text-xs leading-relaxed text-muted">
          <p>Applies to the next message.</p>
          <UiHelp about="when changes apply" :text="current.notices.join('\n\n')" />
        </div>
        <Teleport defer to="#coding-configuration-actions" :disabled="!actionsBesideScroll">
          <div
            ref="saveBar"
            role="group"
            aria-label="Configuration actions"
            tabindex="-1"
            class="mx-auto mb-4 flex w-full max-w-180 flex-wrap items-center justify-between gap-x-5 gap-y-2 rounded-[20px] border py-2 pr-2 pl-5 shadow-pop focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-accent phone:mb-[max(12px,env(safe-area-inset-bottom))]"
            :class="dirty ? 'border-ink bg-ink text-canvas' : 'border-line bg-surface text-muted'"
            @click="focusActionGroup"
          >
            <span class="inline-flex min-h-9 items-center gap-2 text-[13px]"><Icon v-if="!dirty" :name="Check" :size="15" />{{ status }}</span>
            <div class="ml-auto flex min-w-0 flex-wrap items-center gap-1">
              <button
                type="button"
                class="max-w-full"
                :class="barButton"
                :disabled="busy || !dirty"
                @click="reload"
              >
                Discard
              </button>
              <button
                type="button"
                class="max-w-full"
                :class="dirty ? barPrimary : barButton"
                :disabled="!dirty || busy || checking || !!validation || !!fieldError"
                @click="save"
              >
                {{ busy ? 'Saving…' : 'Save configuration' }}
              </button>
            </div>
          </div>
        </Teleport>
      </template>
    </template>
    <Modal v-if="pendingLeave" title="Discard configuration changes?" @close="resolveLeave(false)">
      <div class="grid gap-5 px-6.5 py-6 phone:p-5">
        <p class="m-0! text-sm text-muted">
          Your changes have not been saved.
        </p>
        <div class="flex justify-end gap-2">
          <UiButton @click="resolveLeave(false)">
            Keep editing
          </UiButton>
          <UiButton variant="primary" @click="resolveLeave(true)">
            Discard changes
          </UiButton>
        </div>
      </div>
    </Modal>
  </div>
</template>
