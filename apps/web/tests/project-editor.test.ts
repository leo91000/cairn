import { expect, it } from 'vitest'
import { projectEditorUrl } from '../src/project-editor'

it('opens only normalized GitHub repositories with VS Code Web', () => {
  for (const origin of ['https://github.com/team/tool.git', 'http://github.com/team/tool.git', 'github.com:team/tool', 'ssh://github.com/team/tool/'])
    expect(projectEditorUrl(origin)).toBe('https://vscode.dev/github/team/tool')

  for (const origin of ['/workspace/tool', 'https://other.example/team/tool', 'https://name@github.com/team/tool', 'https://github.com/team/tool?ref=dev', 'github.com:team/..'])
    expect(projectEditorUrl(origin)).toBeUndefined()
})
