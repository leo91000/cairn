<script setup lang="ts">
import type { SkillGroup } from '../skills'
import { Search, TriangleAlert } from '../icons'
import { useListSearch } from '../list-search'
import {
  skillKey,
  skillPath,
  skillTitle,
  standsForProject,
} from '../skills'
import Icon from './Icon.vue'

// The skills an agent can be given, grouped by where they work.
defineProps<{ groups: SkillGroup[], selected?: string }>()
const query = defineModel<string>('query', { required: true })
const {
  search,
  list,
  move,
  clear,
} = useListSearch(query)
</script>

<template>
  <section
    ref="list"
    aria-label="Skill list"
    class="grid min-h-0 flex-1 auto-rows-max grid-cols-1 content-start overflow-y-auto px-3 pb-6 [scrollbar-width:thin] phone:px-0"
    @keydown.down="move($event, 1)"
    @keydown.up="move($event, -1)"
  >
    <label class="sticky top-0 z-10 mb-1 flex! h-10 flex-row! items-center gap-2.5! rounded-[13px] border border-line bg-surface px-3 text-subtle focus-within:border-focus-ring phone:h-11">
      <Icon :name="Search" :size="16" class="shrink-0" />
      <input
        ref="search"
        v-model="query"
        type="search"
        class="min-w-0 flex-1 border-0! bg-transparent! p-0! text-[13px]! shadow-none! outline-none! phone:text-[16px]!"
        placeholder="Find a skill"
        aria-label="Find a skill"
        @keydown.esc="clear"
      >
      <kbd v-if="!query" aria-hidden="true" class="keycap phone:hidden!">/</kbd>
    </label>
    <p v-if="!groups.length" role="status" class="px-2.5 py-4 text-[13px] text-muted">
      No skill matches “{{ query.trim() }}”.
    </p>
    <template v-for="group in groups" :key="group.scope">
      <h2 :id="`skills-${group.scope}`" class="mt-4 mb-1 truncate px-3 font-sans text-[13px]! leading-5! font-semibold! text-muted">
        {{ group.title }} <span v-if="!group.skills.every(standsForProject)" class="ml-1 font-medium">{{ group.skills.filter(skill => !standsForProject(skill)).length }}</span>
      </h2>
      <ul :aria-labelledby="`skills-${group.scope}`" class="grid grid-cols-1 gap-px">
        <li v-for="(skill, index) in group.skills" :key="skill.name">
          <RouterLink
            :to="skillPath(skill)"
            class="flex min-h-14 scroll-mt-13 scroll-mb-2 items-center gap-3 rounded-[14px] px-3 py-2 transition-colors focus-visible:outline-2 focus-visible:-outline-offset-2 focus-visible:outline-accent"
            :class="selected === skillKey(skill) ? 'bg-surface shadow-card' : 'hover:bg-table-hover'"
            :aria-current="selected === skillKey(skill) ? 'page' : undefined"
            :aria-label="skillTitle(skill)"
            :aria-describedby="`skill-${group.scope}-${index}`"
            :data-skill="skillKey(skill)"
          >
            <span class="min-w-0 flex-1 leading-snug">
              <span class="block truncate text-sm font-semibold text-ink">{{ skillTitle(skill) }}</span>
              <span :id="`skill-${group.scope}-${index}`" class="block truncate text-[13px]" :class="skill.valid ? 'text-muted' : 'font-semibold text-danger'">{{ skill.valid ? skill.description : 'Needs attention' }}</span>
            </span>
            <Icon
              v-if="!skill.valid"
              :name="TriangleAlert"
              :size="17"
              class="shrink-0 text-danger"
            />
          </RouterLink>
        </li>
      </ul>
    </template>
  </section>
</template>
