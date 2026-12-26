<script setup lang="ts">
import type { Project } from '../../../../packages/contracts/contracts'
import type { Catalog } from '../plugins'
import { onMounted, ref } from 'vue'
import { deleteProject } from '../../../../packages/contracts/generated/deleteProject'
import { listPluginPackages } from '../../../../packages/contracts/generated/listPluginPackages'
import { analytics } from '../analytics'
import {
  api,
  forgetDeleted,
  listKnown,
  listStatus,
  notify,
  refresh,
  state,
} from '../api'
import Empty from '../components/Empty.vue'
import Icon from '../components/Icon.vue'
import ProjectCard from '../components/ProjectCard.vue'
import ProjectEditor from '../components/ProjectEditor.vue'
import RemovalDialog from '../components/RemovalDialog.vue'
import ResourceListStatus from '../components/ResourceListStatus.vue'
import UiButton from '../components/UiButton.vue'
import UiHelp from '../components/UiHelp.vue'
import { Plus } from '../icons'
import { useSteadyFocus } from '../navigation-focus'

// The project being changed, or null while one is added.
const editing = ref<Project | null>()
const deleting = ref<Project | null>(null)
const heading = ref<HTMLElement>()

// Ready before a project is added. Members do not see plugins.
const catalog = ref<Catalog>()
onMounted(async () => {
  if (state.installationRole === 'owner')
    catalog.value = await listPluginPackages(api, {}).catch(() => undefined)
})

// The first project replaces the invitation the form was opened from.
let editOpener: Element | null = null

function focusAfterEdit() {
  return editOpener && !editOpener.isConnected ? heading.value : undefined
}

function edit(item?: Project) {
  if (state.installationRole === 'member')
    return

  editOpener = state.projects.length ? null : document.activeElement
  editing.value = item ?? null
}

useSteadyFocus(held => held.closest('.project-card') ? () => heading.value : undefined)

async function remove(projectId: string) {
  await deleteProject(api, { projectId })
  analytics.track('project_deleted')
  forgetDeleted('projects', projectId)
  notify('Removed')
  // A list that cannot be read now has its own message.
  void refresh().catch(() => {})
}
</script>

<template>
  <div class="page-heading flex items-center justify-between gap-5 mb-[27px] phone:gap-2.5 phone:flex-wrap phone:mb-[21px]">
    <div>
      <h1 ref="heading" tabindex="-1" class="outline-none">
        Projects
      </h1>
      <p class="mt-2 text-sm! text-muted phone:hidden">
        What your agents work on.
      </p>
    </div>
    <UiButton v-if="state.installationRole === 'owner'" variant="primary" @click="edit()">
      <Icon :name="Plus" :size="17" />Add a project
    </UiButton>
  </div>
  <ResourceListStatus kind="projects" />
  <ResourceListStatus
    v-if="listStatus.projects.phase !== 'error'"
    kind="agents"
    errors-only
    class="mb-4"
  />
  <div v-if="state.projects.length" class="@container">
    <ul class="grid grid-cols-2 gap-3.5 @max-[720px]:grid-cols-1" aria-label="Projects">
      <li v-for="project in state.projects" :key="project.id" class="grid min-w-0 grid-cols-1">
        <ProjectCard :project="project" @edit="edit(project)" @remove="deleting = project" />
      </li>
    </ul>
  </div>
  <Empty
    v-else-if="listKnown('projects')"
    title="Where should the work happen?"
    description="Add a directory or import a repository."
  >
    <div class="flex items-center justify-center gap-2.5">
      <UiButton v-if="state.installationRole === 'owner'" @click="edit()">
        <Icon :name="Plus" :size="16" />Add your first project
      </UiButton>
      <UiHelp about="Projects" text="Choose an existing directory on your server, or import a project through a plugin such as GitHub. Agents work on private copies in their workspaces." />
    </div>
  </Empty>
  <ProjectEditor
    v-if="editing !== undefined"
    :project="editing ?? undefined"
    :catalog="catalog"
    :return-focus="focusAfterEdit"
    @close="editing = undefined"
  />
  <RemovalDialog
    v-if="deleting"
    :name="deleting.name"
    :remove="() => remove(deleting!.id)"
    :return-focus="heading"
    @close="deleting = null"
  />
</template>
