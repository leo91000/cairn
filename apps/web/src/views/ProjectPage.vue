<script setup lang="ts">
import type { Project } from '../../../../packages/contracts/contracts'
import {
  computed,
  inject,
  nextTick,
  ref,
} from 'vue'
import { useRoute, useRouter } from 'vue-router'
import { MAIN_AGENT_ID } from '../../../../packages/contracts/constants'
import { deleteProject } from '../../../../packages/contracts/generated/deleteProject'
import { listHookRules } from '../../../../packages/contracts/generated/listHookRules'
import { worksIn } from '../agent-use'
import { analytics } from '../analytics'
import {
  api,
  canStartChatAs,
  forgetDeleted,
  listKnown,
  listStatus,
  notify,
  refresh,
  state,
} from '../api'
import ActivityRules from '../components/ActivityRules.vue'
import AgentAvatar from '../components/AgentAvatar.vue'
import Icon from '../components/Icon.vue'
import MenuButton from '../components/MenuButton.vue'
import NewConversationLink from '../components/NewConversationLink.vue'
import ProjectEditor from '../components/ProjectEditor.vue'
import RemovalDialog from '../components/RemovalDialog.vue'
import ResourceListStatus from '../components/ResourceListStatus.vue'
import WorkActivity from '../components/WorkActivity.vue'
import WorkspaceLink from '../components/WorkspaceLink.vue'
import {
  filFilter,
  filProject,
  filScrollAnchor,
  filScrollOffset,
  filSearchOpen,
} from '../fil-view'
import {
  ArrowLeft,
  BookOpen,
  ExternalLink,
  Folder,
  FolderGit2,
  GitBranch,
  Inbox,
  MessageCircle,
  MoreHorizontal,
  Pencil,
  Trash2,
  TriangleAlert,
} from '../icons'
import { focusIsUnclaimed, useSteadyFocus } from '../navigation-focus'
import { identityColor, projectActivity } from '../signal'
import { skillPath, skillTitle } from '../skills'
import { workspaceFilKey } from '../workspace-actions'

// One project: its conversations, the rules that start work there, who may work in it, its skills and its code.
const route = useRoute()
const router = useRouter()
const shell = inject(workspaceFilKey)!
const id = computed(() => String(route.params.id))
const project = computed(() => state.projects.find(item => item.id === id.value))
const owner = computed(() => state.installationRole === 'owner')
const heading = ref<HTMLElement>()
// Kept as they were opened: the project may go meanwhile.
const editing = ref<Project>()
const deleting = ref<Project>()
const focusOnTitle = () => project.value ? undefined : heading.value

const activity = computed(() => projectActivity(shell.fil.value, id.value))
const agents = computed(() => state.agents
  .filter(agent => worksIn(agent, id.value) && canStartChatAs(agent.id))
  .sort((a, b) => Number(b.id === MAIN_AGENT_ID) - Number(a.id === MAIN_AGENT_ID)))
const skills = computed(() => state.skills.filter(skill => skill.scope === id.value))

/** Older installations list the rules without the projects they start work in. */
const untold = ref(false)

async function rules() {
  const { rules: found } = await listHookRules(api, {})
  untold.value = found.some(rule => !rule.startedProjectIds)
  return found.filter(rule => rule.startedProjectIds?.includes(id.value))
}

async function showInFil() {
  const before = [filProject.value, filFilter.value, filSearchOpen.value, filScrollAnchor.value, filScrollOffset.value] as const
  filProject.value = id.value
  filFilter.value = ''
  filSearchOpen.value = false
  // Another list starts from its top.
  filScrollAnchor.value = null
  filScrollOffset.value = null
  if (await router.push('/')) {
    [filProject.value, filFilter.value, filSearchOpen.value, filScrollAnchor.value, filScrollOffset.value] = before
    return
  }

  // What opened it is gone.
  await nextTick()
  if (focusIsUnclaimed(document))
    [...document.querySelectorAll<HTMLElement>('[data-responsive-nav="fil-project"]')].find(control => control.getClientRects().length)?.focus({ preventScroll: true })
}

async function remove(removed: string) {
  const here = route.path
  await deleteProject(api, { projectId: removed })
  analytics.track('project_deleted')
  // The reader may have gone back while it was being deleted.
  if (route.path === here) {
    // It is deleted even when the list cannot open.
    await router.push('/projects').catch(() => {})
    await nextTick()
    if (focusIsUnclaimed(document))
      document.querySelector<HTMLElement>('#main-content h1')?.focus({ preventScroll: true })
  }

  forgetDeleted('projects', removed)
  notify('Removed')
  // A list that cannot be read now has its own message.
  void refresh().catch(() => {})
}

// What changes elsewhere takes a row away: the keyboard goes to the title of the page.
useSteadyFocus(() => () => heading.value)

const pill = 'press pointer-events-auto inline-flex h-9 items-center justify-center gap-2 rounded-full border border-line bg-surface text-[13px] font-semibold text-ink shadow-card hover:bg-raised focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-accent phone:h-11'
</script>

<template>
  <div class="relative flex min-h-full w-full min-w-0 flex-col">
    <div aria-hidden="true" class="project-halo pointer-events-none absolute -inset-x-9 -top-8 h-72 tablet:-inset-x-6 phone:-inset-x-3 phone:h-56" :style="{ '--project-color': identityColor(id) }" />
    <div class="pointer-events-none sticky top-3.5 z-20 -mt-4.5 flex h-9 shrink-0 items-center gap-2 phone:top-1 phone:-mt-1.5 phone:h-11">
      <WorkspaceLink
        to="/projects"
        class="hidden! w-11 phone:inline-flex!"
        :class="pill"
        aria-label="Back to projects"
        title="Back to projects"
        data-responsive-nav="/projects"
      >
        <Icon :name="ArrowLeft" :size="18" />
      </WorkspaceLink>
      <div v-if="project" class="-mr-5 ml-auto flex items-center gap-2 tablet:-mr-2 phone:mr-0">
        <NewConversationLink
          v-if="agents.length"
          :query="{ project: id }"
          class="px-4"
          :class="pill"
        >
          <Icon :name="MessageCircle" :size="16" />New task<span class="sr-only"> in {{ project.name }}</span>
        </NewConversationLink>
        <MenuButton :label="`More for ${project.name}`" :trigger-class="[pill, 'w-9 phone:w-11']" :width="236">
          <template #trigger>
            <Icon :name="MoreHorizontal" :size="18" />
          </template>
          <template #default="{ select }">
            <button
              type="button"
              role="menuitem"
              tabindex="-1"
              class="menu-item"
              @click="select(showInFil)"
            >
              <Icon :name="Inbox" :size="16" />Show it alone in the Fil
            </button>
            <template v-if="owner">
              <button
                type="button"
                role="menuitem"
                tabindex="-1"
                class="menu-item"
                @click="select(() => editing = project)"
              >
                <Icon :name="Pencil" :size="16" />Edit {{ project.name }}
              </button>
              <button
                type="button"
                role="menuitem"
                tabindex="-1"
                class="menu-item text-danger"
                @click="select(() => deleting = project)"
              >
                <Icon :name="Trash2" :size="16" />Delete {{ project.name }}
              </button>
            </template>
          </template>
        </MenuButton>
      </div>
    </div>

    <div class="@container relative mx-auto w-full max-w-235 min-w-0 flex-1 pt-10 pb-6 phone:pt-5">
      <template v-if="project">
        <header class="mb-8 flex min-w-0 items-center gap-5 phone:gap-3.5">
          <span class="project-mark grid size-16 shrink-0 place-items-center rounded-[20px] phone:size-13 phone:rounded-2xl" :style="{ '--project-color': identityColor(id) }"><Icon :name="FolderGit2" :size="28" /></span>
          <div class="min-w-0 flex-1">
            <h1
              ref="heading"
              tabindex="-1"
              class="truncate text-[30px]! leading-tight! font-extrabold! tracking-[-0.035em]! outline-none phone:text-2xl!"
              :title="project.name"
            >
              {{ project.name }}
            </h1>
            <p v-if="project.description" class="mt-0.5 wrap-anywhere text-[15px] leading-snug text-muted phone:text-sm">
              {{ project.description }}
            </p>
          </div>
        </header>
        <div class="grid min-w-0 grid-cols-[minmax(0,1fr)_288px] gap-x-11 gap-y-8 @max-[760px]:grid-cols-1">
          <WorkActivity
            :activity="activity"
            :name="project.name"
            quiet="Nothing in progress here."
            :place="item => item.agent"
            @all="showInFil"
          />

          <div class="grid min-w-0 grid-cols-1 content-start gap-8">
            <ActivityRules
              :key="id"
              title="Rules that start work here"
              :name="project.name"
              :read="rules"
            >
              <template v-if="untold">
                This installation does not tell yet which rules start work here. Update it to see them.
              </template>
              <template v-else>
                No rule names this project.
                <WorkspaceLink to="/rules/new" class="font-semibold text-accent hover:underline">
                  Add a rule
                </WorkspaceLink>
              </template>
            </ActivityRules>

            <section aria-labelledby="project-agents">
              <h2 id="project-agents" class="mb-1 text-base! font-bold!">
                Agents
              </h2>
              <ResourceListStatus kind="agents" errors-only />
              <ul v-if="agents.length" class="-mx-2.5 grid grid-cols-1">
                <li v-for="agent in agents" :key="agent.id">
                  <component
                    :is="owner ? WorkspaceLink : 'span'"
                    :to="owner ? `/agents/${agent.id}` : undefined"
                    class="flex min-h-10 min-w-0 items-center gap-2.5 rounded-lg px-2.5 py-1 text-[13px] font-semibold text-ink phone:min-h-11"
                    :class="{ 'hover:bg-hover focus-visible:outline-2 focus-visible:-outline-offset-2 focus-visible:outline-accent': owner }"
                  >
                    <AgentAvatar :name="agent.name" :identity="agent.id" :size="26" />
                    <span class="min-w-0 truncate" :title="agent.name">{{ agent.name }}</span>
                  </component>
                </li>
              </ul>
              <p v-else-if="listKnown('agents') && (owner || state.usableAgents)" class="mt-1 text-[13px] leading-relaxed text-muted">
                {{ owner ? 'No agent may work here. Open one and give it access to this project.' : 'No agent you may use works here.' }}
              </p>
            </section>

            <section v-if="skills.length || listStatus.skills.phase === 'error'" aria-labelledby="project-skills">
              <h2 id="project-skills" class="mb-1 text-base! font-bold!">
                Skills
              </h2>
              <ResourceListStatus kind="skills" errors-only />
              <ul class="-mx-2.5 grid grid-cols-1">
                <li v-for="skill in skills" :key="skill.name">
                  <WorkspaceLink :to="skillPath(skill)" class="flex min-h-9 min-w-0 items-center gap-2.5 rounded-lg px-2.5 py-1.5 text-[13px] text-ink hover:bg-hover focus-visible:outline-2 focus-visible:-outline-offset-2 focus-visible:outline-accent phone:min-h-11">
                    <Icon
                      :name="skill.valid ? BookOpen : TriangleAlert"
                      :size="16"
                      class="shrink-0"
                      :class="skill.valid ? 'text-muted' : 'text-warning'"
                    />
                    <span class="min-w-0 truncate" :title="skillTitle(skill)">{{ skillTitle(skill) }}</span>
                  </WorkspaceLink>
                </li>
              </ul>
            </section>

            <section aria-labelledby="project-code">
              <h2 id="project-code" class="mb-1.5 text-base! font-bold!">
                Code
              </h2>
              <dl class="grid gap-3 text-[13px] leading-snug">
                <div class="flex gap-2.5">
                  <Icon :name="GitBranch" :size="16" class="mt-0.5 shrink-0 text-muted" />
                  <div class="min-w-0">
                    <dt class="text-muted">
                      New work starts from
                    </dt>
                    <dd class="wrap-anywhere text-ink">
                      {{ project.sourceMode === 'local' ? `The local branch ${project.baseBranch}` : `The latest ${project.baseBranch} of the remote` }}
                    </dd>
                  </div>
                </div>
                <div v-if="project.origin" class="flex gap-2.5">
                  <Icon :name="ExternalLink" :size="16" class="mt-0.5 shrink-0 text-muted" />
                  <div class="min-w-0">
                    <dt class="text-muted">
                      Repository
                    </dt>
                    <dd class="wrap-anywhere text-ink">
                      <a
                        v-if="project.origin.startsWith('https://')"
                        :href="project.origin"
                        target="_blank"
                        rel="noopener noreferrer"
                        class="hover:text-accent hover:underline"
                        @click="analytics.track('project_repository_opened')"
                      >{{ project.origin }}</a>
                      <template v-else>
                        {{ project.origin }}
                      </template>
                    </dd>
                  </div>
                </div>
                <div v-if="project.path" class="flex gap-2.5">
                  <Icon :name="Folder" :size="16" class="mt-0.5 shrink-0 text-muted" />
                  <div class="min-w-0">
                    <dt class="text-muted">
                      Directory on the server
                    </dt>
                    <dd class="wrap-anywhere text-ink">
                      {{ project.path }}
                    </dd>
                  </div>
                </div>
              </dl>
            </section>
          </div>
        </div>
      </template>
      <template v-else>
        <h1 ref="heading" tabindex="-1" class="mb-4 text-[30px]! font-extrabold! outline-none phone:text-2xl!">
          Project
        </h1>
        <ResourceListStatus kind="projects" />
        <p v-if="listKnown('projects')" class="rounded-[18px] border border-dashed border-line p-6 text-sm text-muted">
          This project no longer exists. <WorkspaceLink to="/projects" class="text-accent hover:underline">
            Back to projects
          </WorkspaceLink>
        </p>
      </template>
    </div>
    <ProjectEditor
      v-if="editing"
      :project="editing"
      :return-focus="focusOnTitle"
      @close="editing = undefined"
    />
    <RemovalDialog
      v-if="deleting"
      :name="deleting.name"
      :remove="() => remove(deleting!.id)"
      :return-focus="heading"
      @close="deleting = undefined"
    />
  </div>
</template>

<style scoped>
.project-halo {
  background: radial-gradient(60% 100% at 50% 0, color-mix(in srgb, var(--project-color) 14%, transparent), transparent);
}

.project-mark {
  background: color-mix(in srgb, var(--project-color) 14%, var(--color-surface));
  color: light-dark(var(--project-color), color-mix(in srgb, var(--project-color) 45%, white));
}
</style>
