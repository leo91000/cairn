<script setup lang="ts">
import type { Skill, SkillBundle } from '../../../../packages/contracts/contracts'
import {
  computed,
  inject,
  nextTick,
  onBeforeUnmount,
  onMounted,
  ref,
  watch,
} from 'vue'
import { useRoute, useRouter } from 'vue-router'
import { deleteSkill } from '../../../../packages/contracts/generated/deleteSkill'
import { analytics } from '../analytics'
import {
  api,
  listKnown,
  notify,
  recheckSkills,
  refresh,
  state,
} from '../api'
import Empty from '../components/Empty.vue'
import Icon from '../components/Icon.vue'
import Modal from '../components/Modal.vue'
import ResourceListStatus from '../components/ResourceListStatus.vue'
import SkillImport from '../components/SkillImport.vue'
import SkillList from '../components/SkillList.vue'
import SkillReader from '../components/SkillReader.vue'
import SkillWorkbench from '../components/SkillWorkbench.vue'
import UiAlert from '../components/UiAlert.vue'
import UiButton from '../components/UiButton.vue'
import UiHelp from '../components/UiHelp.vue'
import { ArrowLeft, Import, Plus } from '../icons'
import { focusAndReveal, focusIsUnclaimed } from '../navigation-focus'
import { phoneLayoutKey } from '../settings-paths'
import { plural } from '../skill-bundle'
import {
  skillGroups,
  skillKey,
  skillPath,
  standsForProject,
} from '../skills'

// The skills on the left, the one being read beside them. Narrow windows show one or the other.
const route = useRoute()
const router = useRouter()
const phone = inject(phoneLayoutKey, ref(false))
const root = ref<HTMLElement>()
const wide = ref(!phone.value)
const heading = ref<HTMLElement>()
const reader = ref<InstanceType<typeof SkillReader>>()
// What takes the place of the reader when there is no skill to read.
const standIn = ref<HTMLElement>()
const query = ref('')
const owner = computed(() => state.installationRole === 'owner')

const groups = computed(() => skillGroups(state.skills, state.projects, query.value))
const first = computed(() => skillGroups(state.skills, state.projects)[0]?.skills[0])
const chosen = computed(() => {
  const { scope, name } = route.params
  return typeof scope === 'string' && scope ? { scope, name: typeof name === 'string' ? name : '' } : undefined
})
const chosenKey = computed(() => chosen.value && skillKey(chosen.value))
// Without a choice, the first skill is read. It stays while the list changes around it.
const standing = ref('')
watch(() => [first.value, state.skills], () => {
  if (!state.skills.some(item => skillKey(item) === standing.value))
    standing.value = first.value ? skillKey(first.value) : ''
}, { immediate: true, flush: 'sync' })
const shownKey = computed(() => chosenKey.value ?? (wide.value ? standing.value : ''))
const skill = computed(() => state.skills.find(item => skillKey(item) === shownKey.value))
// A skill just added opens before the list that names it arrives.
const arriving = ref('')
const missing = computed(() => !!chosen.value && !skill.value && arriving.value !== chosenKey.value && listKnown('skills'))
// The project of a skill may only be out of reach: the skill is not known to be gone.
const unreadable = computed(() => skill.value
  ? [skill.value].find(standsForProject)
  : missing.value ? state.skills.find(item => item.scope === chosen.value!.scope && standsForProject(item)) : undefined)
const listShown = computed(() => wide.value || !chosen.value)
const none = computed(() => !state.skills.length && listKnown('skills'))

// `undefined` keeps the workbench closed; `null` opens it on a new skill.
const editing = ref<{ scope: string, name: string } | null>()
const importing = ref(false)
const importer = ref<InstanceType<typeof SkillImport>>()
const added = ref<{ scope: string, name: string }>()
const version = ref(0)

function edit(target: { scope: string, name: string } | null) {
  added.value = undefined
  editing.value = target
}

async function closeWorkbench() {
  const opened = added.value
  editing.value = undefined
  added.value = undefined
  version.value++
  if (opened) {
    const key = skillKey(opened)
    if (!state.skills.some(item => skillKey(item) === key)) {
      arriving.value = key
      recheckSkills().catch(() => {}).finally(() => arriving.value = '')
    }

    await router.push(skillPath(opened))
  }

  await nextTick()
  if (focusLost())
    settleFocus()
}

async function imported(bundle: SkillBundle) {
  importing.value = false
  analytics.track('skill_imported', { scope: bundle.scope === 'global' ? 'global' : 'project' })
  notify(`Imported ${bundle.name}`)
  edit({ scope: bundle.scope, name: bundle.name })
  added.value = { scope: bundle.scope, name: bundle.name }
  await refresh()
}

const deleting = ref<Skill>()
// By skill: the page may lead to another one, and its own dialog, before the first removal ends.
const removals = ref(new Set<string>())
const removing = computed(() => !!deleting.value && removals.value.has(skillKey(deleting.value)))
const removeError = ref('')

function askRemoval(target: Skill) {
  removeError.value = ''
  deleting.value = target
}

function cancelRemoval() {
  if (!removing.value)
    deleting.value = undefined
}

async function remove() {
  const target = deleting.value
  if (!target || removing.value)
    return

  const key = skillKey(target)
  const asked = () => !!deleting.value && skillKey(deleting.value) === key
  removals.value.add(key)
  removeError.value = ''
  try {
    await deleteSkill(api, { scope: target.scope, name: target.name })
  }
  catch (e) {
    if (asked())
      removeError.value = (e as Error).message
    else
      notify(`${target.name} was not removed. ${(e as Error).message}`)
    return
  }
  finally {
    removals.value.delete(key)
  }

  analytics.track('skill_deleted', { scope: target.scope === 'global' ? 'global' : 'project' })
  state.skills = state.skills.filter(item => skillKey(item) !== key)
  const shown = asked()
  if (chosenKey.value === key)
    await router.replace('/skills')
  notify(`${target.name} removed`)
  if (shown) {
    deleting.value = undefined
    await nextTick()
    focusAndReveal(heading.value)
  }

  await refresh()
}

// The reader or the row that had the keyboard goes away when the page changes shape.
let lastRead = ''

function focusLost() {
  const active = document.activeElement
  return focusIsUnclaimed(document) || (!!root.value?.contains(active) && !active!.getClientRects().length)
}

function settleFocus(reading = false) {
  if (!listShown.value || (reading && reader.value)) {
    if (reader.value)
      reader.value.focus()
    else
      standIn.value?.focus({ preventScroll: true })
    return
  }

  const row = lastRead && root.value?.querySelector<HTMLElement>(`[data-skill="${CSS.escape(lastRead)}"]`)
  focusAndReveal(row || null) || focusAndReveal(heading.value)
}

watch([chosenKey, wide], async ([now, nowWide], [previous, wasWide]) => {
  // Going elsewhere leaves the dialogs of the skill that was here, but an import under way says how it ends.
  const dialog = now !== previous && !importer.value?.running && (editing.value !== undefined || importing.value || !!deleting.value)
  if (dialog) {
    if (editing.value !== undefined)
      version.value++
    editing.value = undefined
    added.value = undefined
    importing.value = false
    deleting.value = undefined
  }

  const held = dialog || (root.value?.contains(document.activeElement) ? document.activeElement : null)
  // A dialog whose opener left with its skill was opened from the page of that skill.
  const reading = nowWide && (dialog || (held instanceof Element && !!held.closest('[data-testid="skill-reader"]')))
  if (previous)
    lastRead = previous
  await nextTick()
  // Choosing in a narrow window replaces the list by the skill, wherever the press left the focus.
  if ((held || (!nowWide && !wasWide)) && editing.value === undefined && !importing.value && !deleting.value && focusLost())
    settleFocus(reading)
})

// The skill arrives, cannot be read any more, or leaves its place to the next one: the keyboard goes on with what replaces it.
watch([() => !!skill.value && !unreadable.value, standing], async () => {
  const held = root.value?.contains(document.activeElement)
  await nextTick()
  if (held && focusLost())
    settleFocus(true)
})

let observer: ResizeObserver | undefined
onMounted(() => {
  const measure = () => {
    const width = root.value?.clientWidth
    if (width)
      wide.value = width >= 720
  }

  // Agents edit skills too: what was read earlier may have changed.
  if (listKnown('skills'))
    recheckSkills().catch(() => {})
  measure()
  observer = new ResizeObserver(measure)
  observer.observe(root.value!)
})
onBeforeUnmount(() => observer?.disconnect())

const listAction = 'grid size-9 shrink-0 place-items-center rounded-[11px] text-muted hover:bg-table-hover hover:text-ink focus-visible:outline-2 focus-visible:outline-accent phone:size-11'
</script>

<template>
  <div ref="root" class="flex min-h-0 min-w-0 flex-1" :class="{ 'flex-col': none && !wide }">
    <div
      v-show="listShown"
      class="flex min-h-0 min-w-0 flex-col pt-7 phone:pt-0"
      :class="wide ? 'w-76 shrink-0 border-r border-line' : { 'flex-1': !none }"
    >
      <div class="mb-3 flex min-h-10 items-center gap-1 pr-3 pl-6 phone:px-1">
        <h1 ref="heading" tabindex="-1" class="mr-auto min-w-0 text-[25px]! leading-tight! font-bold! outline-none phone:text-[32px]!">
          Skills
        </h1>
        <template v-if="owner">
          <button
            type="button"
            :class="listAction"
            aria-label="Import"
            title="Import a skill"
            @click="importing = true"
          >
            <Icon :name="Import" :size="18" />
          </button>
          <button
            type="button"
            :class="listAction"
            aria-label="New skill"
            title="New skill"
            @click="edit(null)"
          >
            <Icon :name="Plus" :size="19" />
          </button>
        </template>
      </div>
      <div class="px-3 empty:hidden phone:px-0">
        <ResourceListStatus kind="skills" />
      </div>
      <SkillList
        v-if="state.skills.length"
        v-model:query="query"
        :groups="groups"
        :selected="skill && skillKey(skill)"
      />
    </div>

    <SkillReader
      v-if="skill && !unreadable"
      :key="skillKey(skill)"
      ref="reader"
      :skill="skill"
      :alone="!wide"
      :version="version"
      @edit="edit({ scope: skill.scope, name: skill.name })"
      @remove="askRemoval(skill)"
    />
    <div
      v-else-if="wide || chosen || none || unreadable"
      ref="standIn"
      tabindex="-1"
      class="grid outline-none min-h-0 min-w-0 flex-1 grid-cols-1 place-content-center-safe overflow-y-auto"
    >
      <RouterLink v-if="chosen && !wide && !missing && !unreadable" to="/skills" class="mb-2 inline-flex min-h-11 items-center gap-1.5 justify-self-start rounded-lg px-3 text-[13px] font-semibold text-muted hover:text-ink focus-visible:outline-2 focus-visible:outline-accent">
        <Icon :name="ArrowLeft" :size="16" />All skills
      </RouterLink>
      <p v-if="chosen && arriving === chosenKey" role="status" class="px-3 text-center text-sm text-muted">
        Loading {{ chosen.name }}…
      </p>
      <Empty v-else-if="unreadable" title="The skills of this project cannot be read" :description="unreadable.error || unreadable.description">
        <UiButton v-if="!wide" @click="router.replace('/skills')">
          All skills
        </UiButton>
      </Empty>
      <Empty v-else-if="missing" title="This skill is not here" description="It was removed or renamed, or it belongs to a project you cannot open.">
        <UiButton @click="router.replace('/skills')">
          All skills
        </UiButton>
      </Empty>
      <div v-else-if="chosen && !wide" class="px-3">
        <ResourceListStatus kind="skills" />
      </div>
      <Empty v-else-if="none" title="Your playbook starts here" description="Add instructions your agents can reuse.">
        <div class="flex flex-wrap items-center justify-center gap-2.5">
          <template v-if="owner">
            <UiButton @click="importing = true">
              <Icon :name="Import" :size="16" />Import a skill
            </UiButton>
            <UiButton variant="primary" @click="edit(null)">
              <Icon :name="Plus" :size="16" />Create your first skill
            </UiButton>
          </template>
          <UiHelp about="Your playbook" text="Add repeatable instructions, scripts and references for reviews, releases, research, and the work you do often." />
        </div>
      </Empty>
    </div>
  </div>

  <SkillWorkbench
    v-if="editing !== undefined"
    :key="editing ? skillKey(editing) : 'new'"
    :target="editing"
    @close="closeWorkbench"
    @created="added = $event"
  />
  <SkillImport
    v-if="importing"
    ref="importer"
    @close="importing = false"
    @imported="imported"
  />
  <Modal v-if="deleting" title="Remove this skill?" @close="cancelRemoval">
    <div class="modal-body grid grid-cols-1 gap-4 px-6.5 py-6 phone:p-5">
      <UiAlert v-if="removeError">
        {{ removeError }}
      </UiAlert>
      <p>
        This removes “{{ deleting.name }}” and its {{ plural(deleting.files ?? 1, 'file') }} from disk.
        Existing run snapshots remain available.
      </p>
    </div>
    <footer class="modal-actions sticky bottom-0 flex justify-end gap-2.5 border-t border-line bg-surface px-6.5 py-4.5 phone:flex-wrap phone:px-5 phone:py-4">
      <UiButton :aria-disabled="removing" @click="cancelRemoval">
        Cancel
      </UiButton>
      <UiButton variant="danger" :aria-disabled="removing" @click="remove">
        {{ removing ? 'Removing…' : 'Remove skill' }}
      </UiButton>
    </footer>
  </Modal>
</template>
