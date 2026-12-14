import {
  afterEach,
  expect,
  it,
  vi,
} from 'vitest'
import { state } from '../src/api'
import { installationPreview, rulePreview } from '../src/page-previews'

const settings = {
  publicUrl: '',
  mcpUrl: '',
  workspaceRoots: [],
  home: '',
  concurrency: 1,
  version: 'test',
  commit: '',
  protocol: '',
}

afterEach(() => {
  vi.useRealTimers()
  installationPreview.clear()
  rulePreview.clear()
})

it('only previews the same filters and expires both pages after 30 seconds', () => {
  vi.useFakeTimers()
  rulePreview.save([], 'first')
  installationPreview.save(settings)
  expect(rulePreview.read('other')).toBeUndefined()
  expect(rulePreview.read('first')).toEqual([])
  expect(installationPreview.read()?.version).toBe('test')
  vi.advanceTimersByTime(30000)
  expect(rulePreview.read('first')).toBeUndefined()
  expect(installationPreview.read()).toBeUndefined()
})

it('drops both previews synchronously across role, session and installation changes', () => {
  for (const change of [{ installationId: 'other' }, { accountId: 'other' }, { csrf: 'new' }, { installationRole: 'member' }, { signingOut: true }]) {
    rulePreview.save([], 'scope')
    installationPreview.save(settings)
    Object.assign(state, change)
    expect(rulePreview.read('scope')).toBeUndefined()
    expect(installationPreview.read()).toBeUndefined()
  }
})
