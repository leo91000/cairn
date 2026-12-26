<script setup lang="ts">
import type { PluginProject, Project } from '../../../../packages/contracts/contracts'
import type { CreateProjectInput } from '../../../../packages/contracts/generated/typescript/CreateProjectInput'
import type { ImportProjectInput } from '../../../../packages/contracts/generated/typescript/ImportProjectInput'
import type { ProjectSettings } from '../../../../packages/contracts/generated/typescript/ProjectSettings'
import type { Catalog } from '../plugins'
import {
  computed,
  nextTick,
  onMounted,
  ref,
} from 'vue'
import { createProject } from '../../../../packages/contracts/generated/createProject'
import { importProject } from '../../../../packages/contracts/generated/importProject'
import { listPluginPackages } from '../../../../packages/contracts/generated/listPluginPackages'
import { replaceProject } from '../../../../packages/contracts/generated/replaceProject'
import { analytics } from '../analytics'
import {
  api,
  notify,
  refresh,
  state,
} from '../api'
import { useBusyFocus } from '../navigation-focus'
import { pluginRequest } from '../plugin-operations'
import { pluginSources } from '../plugin-sources'
import { instanceNoun } from '../plugins'
import { useResourceSave } from '../resourceSave'
import Modal from './Modal.vue'
import PluginProjectPicker from './PluginProjectPicker.vue'
import UiAlert from './UiAlert.vue'
import UiButton from './UiButton.vue'
import UiHelp from './UiHelp.vue'
import VirtualSelect from './VirtualSelect.vue'

// Adds a project, or changes `project`.
const props = defineProps<{
  project?: Project
  /** The plugins known so far, whose projects can be imported; read again here. */
  catalog?: Catalog
  /** Takes the keyboard when what opened this dialog is gone. */
  returnFocus?: () => HTMLElement | undefined
}>()
const emit = defineEmits<{ close: [] }>()
const resourceSave = useResourceSave()
const editing = resourceSave.savedId
const pendingCreation = resourceSave.pendingCreation
const openedId = props.project?.id ?? null
resourceSave.reset(openedId)
const saveAlert = ref<InstanceType<typeof UiAlert>>()
const revision = ref(props.project?.revision ?? '')
const busy = ref(false)
const error = ref('')
const form = ref<ProjectSettings>({
  name: props.project?.name ?? '',
  description: props.project?.description ?? '',
  path: props.project?.path ?? '',
  baseBranch: props.project?.baseBranch ?? 'main',
  sourceMode: props.project?.sourceMode ?? 'remote',
})
const startHelp = [
  'Latest remote branch: fetch a fresh copy; local files stay untouched.',
  'Local branch snapshot: use committed files from the local branch.',
].join('\n\n')
// "local", or the key of a plugin's project source to import from.
const projectMode = ref('local')
const instance = ref('')
const picked = ref('')

// Members do not see plugins, nor the project sources they offer.
const catalog = ref<Catalog>(props.catalog ?? { packages: [], capabilities: [], connections: [] })

const sources = computed(() => pluginSources(catalog.value, 'projectSources'))
const importSource = computed(() => editing.value ? undefined : sources.value.find(source => source.key === projectMode.value))
const modes = computed(() => [
  { value: 'local', label: 'Server directory' },
  ...sources.value.map(source => ({ value: source.key, label: source.title, description: source.pluginName })),
])
// An instance is chosen only when the package has several.
const instances = computed(() => (importSource.value?.instances ?? []).map(connection => ({ value: connection.id, label: connection.name, description: connection.status.message || undefined })))
const instanceLabel = computed(() => instanceNoun(catalog.value.packages.find(entry => entry.id === importSource.value?.pluginId)?.manifest))

async function loadCatalog() {
  if (state.installationRole === 'owner')
    catalog.value = await listPluginPackages(api, {}).catch(() => catalog.value)
}

if (!props.project)
  onMounted(loadCatalog)

function chooseSource() {
  instance.value = importSource.value?.instances[0]?.id ?? ''
  picked.value = ''
}

function selectProject(project: PluginProject) {
  picked.value = project.id
  form.value.name = (project.projectName || project.name).slice(0, 100)
  form.value.description = project.description.slice(0, 500)
  form.value.baseBranch = project.defaultBranch || form.value.baseBranch
}

type ProjectCreation = { registered: CreateProjectInput } | { imported: ImportProjectInput }

function createdProject(creation: ProjectCreation): Promise<Project> {
  return 'imported' in creation ? importProject(pluginRequest, creation.imported) : createProject(api, creation.registered)
}

async function updateProject(projectId: string) {
  const saved = await replaceProject(api, { projectId, revision: revision.value, settings: form.value })
  revision.value = saved.revision
  return saved
}

useBusyFocus(() => busy.value)

async function save() {
  if (busy.value || (importSource.value && !picked.value))
    return
  busy.value = true
  error.value = ''
  let phase: 'save' | 'refresh' = 'save'
  try {
    const importing = importSource.value
    const wasNew = !editing.value
    await resourceSave.save<Project, ProjectCreation>({
      // Imports recover by their source identity; the creation ID belongs only to registered projects.
      creation: creationId => importing
        ? {
            imported: {
              pluginId: importing.pluginId,
              source: importing.source,
              instance: instance.value,
              id: picked.value,
              name: form.value.name,
              description: form.value.description,
              baseBranch: form.value.baseBranch,
            },
          }
        : { registered: { creationId, settings: form.value } },
      create: createdProject,
      update: updateProject,
      onCreated: (created) => {
        revision.value = created.revision
        if (importing) {
          form.value.path = created.path
          form.value.sourceMode = created.sourceMode
        }
      },
    })
    phase = 'refresh'
    await refresh()
    analytics.track(wasNew ? 'project_created' : 'project_updated', wasNew ? { source: importing ? 'plugin' : 'manual' } : undefined)
    notify('Project saved')
    emit('close')
  }
  catch (e) {
    const detail = (e as Error).message
    let summary: string
    if (phase === 'refresh')
      summary = 'Project saved, but the workspace could not be reloaded.'
    else if (editing.value && editing.value !== openedId)
      summary = 'Project saved, but the latest changes could not be saved.'
    else if (pendingCreation.value)
      summary = 'Could not confirm whether the project was saved. Retry to recover it safely.'
    else
      summary = 'Could not save the project.'
    error.value = detail ? `${summary} ${detail}` : summary

    // The alert follows the whole form; bring it above the sticky actions on small screens.
    await nextTick()
    saveAlert.value?.$el.scrollIntoView?.({ block: 'nearest' })
  }
  finally {
    busy.value = false
  }
}
</script>

<template>
  <Modal
    :title="`${editing ? 'Edit' : 'New'} project`"
    :return-focus="returnFocus"
    @close="!busy && emit('close')"
  >
    <form @submit.prevent="save">
      <div class="modal-body form-grid grid grid-cols-[1fr_1fr] gap-5 phone:grid-cols-1 phone:gap-4.5 px-6.5 py-6 phone:p-5">
        <div v-if="!editing" class="col-span-2 phone:col-span-1 grid gap-4">
          <VirtualSelect
            v-model="projectMode"
            label="Add from"
            :disabled="busy || pendingCreation"
            :options="modes"
            @update:model-value="chooseSource"
          />
          <VirtualSelect
            v-if="importSource && instances.length > 1"
            v-model="instance"
            :label="instanceLabel"
            :disabled="busy || pendingCreation"
            :options="instances"
            @update:model-value="picked = ''"
          />
          <PluginProjectPicker
            v-if="importSource && instance"
            :source="importSource"
            :instance="instance"
            :disabled="busy || pendingCreation"
            :selected="picked"
            @select="selectProject"
          />
        </div>
        <label class="span-2 col-span-2 phone:col-span-1">Name<input
          v-model="form.name"
          required
          autofocus
          maxlength="100"
          placeholder="e.g. SheetOM"
        ></label><label class="span-2 col-span-2 phone:col-span-1">Description<textarea
          v-model="form.description"
          rows="2"
          maxlength="500"
          placeholder="A short reminder of what this is for."
        /></label>
        <div v-if="!importSource" class="relative min-w-0">
          <VirtualSelect
            v-model="form.sourceMode"
            label="New work starts from"
            :options="[{ value: 'remote', label: 'Latest remote branch', description: 'Fetches a fresh copy' }, { value: 'local', label: 'Local branch snapshot', description: 'Committed files only' }]"
          />
          <UiHelp about="New work starts from" :text="startHelp" corner />
        </div>
        <div v-if="!importSource" class="span-2 relative col-span-2 phone:col-span-1">
          <label>Project directory<input
            v-model="form.path"
            required
            placeholder="/workspaces/my-project"
            aria-describedby="project-directory-help"
          ></label>
          <UiHelp
            id="project-directory-help"
            about="Project directory"
            text="Must be inside one of your configured workspace roots."
            corner
          />
        </div>
        <div class="span-2 relative col-span-2 phone:col-span-1">
          <label>Base branch<input
            v-model="form.baseBranch"
            required
            placeholder="main"
            aria-describedby="base-branch-help"
          ></label>
          <UiHelp
            id="base-branch-help"
            about="Base branch"
            text="Used for new private workspaces."
            corner
          />
        </div>
        <UiAlert v-if="error" ref="saveAlert" class="col-span-2 scroll-mb-24 phone:col-span-1">
          {{ error }}
        </UiAlert>
      </div>
      <footer class="modal-actions flex justify-end gap-2.5 bg-surface border-t border-line sticky bottom-0 phone:flex-wrap px-6.5 py-4.5 phone:px-5 phone:py-4">
        <UiButton type="button" :disabled="busy" @click="emit('close')">
          Cancel
        </UiButton><UiButton variant="primary" type="submit" :disabled="busy || (importSource && !picked)">
          {{ busy ? "Saving…" : "Save project" }}
        </UiButton>
      </footer>
    </form>
  </Modal>
</template>
