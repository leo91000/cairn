import type { IconName } from './icons'
import type { SkillFileKind } from './skill-bundle'
import { computed } from 'vue'
import { exportSkillArchive } from '../../../packages/contracts/generated/exportSkillArchive'
import { api, notify, state } from './api'
import {
  BookOpen,
  FileBox,
  FileImage,
  FileTerminal,
  FileText,
  FolderGit2,
  Globe,
} from './icons'
import { downloadArchive, saveBytes } from './skill-bundle'

export const skillFileIcons: Record<SkillFileKind, IconName> = {
  manifest: BookOpen,
  markdown: FileText,
  script: FileTerminal,
  image: FileImage,
  text: FileText,
  binary: FileBox,
}

export const skillScopes = computed(() => [
  {
    value: 'global',
    label: 'Global',
    description: 'Available to every project',
    group: 'Workspace',
    icon: Globe,
  },
  ...state.projects.map(project => ({
    value: project.id,
    label: project.name,
    description: project.path,
    group: 'Projects',
    icon: FolderGit2,
  })),
])

export async function downloadSkillArchive(scope: string, name: string) {
  const archive = await downloadArchive((offset, revision) => exportSkillArchive(api, {
    scope,
    name,
    offset,
    revision,
  }))
  saveBytes(archive.bytes, archive.filename, 'application/zip')
  notify(`Downloaded ${archive.filename}`)
}
