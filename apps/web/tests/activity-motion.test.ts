import type { StepSnapshot } from '../src/activity-motion'
import { readFileSync } from 'node:fs'
import { describe, expect, it } from 'vitest'
import { diffShare, stepChanges, stepPhase } from '../src/activity-motion'

const steps = (...entries: [string, StepSnapshot['phase']][]): StepSnapshot[] => entries.map(([id, phase]) => ({ id, phase }))

describe('step changes', () => {
  it('names a step by its state', () => {
    expect(stepPhase({ failed: true, running: true })).toBe('failed')
    expect(stepPhase({ failed: false, running: true })).toBe('running')
    expect(stepPhase({ failed: false, running: false })).toBe('done')
  })

  it('lets a step joining the end of the timeline arrive', () => {
    const before = steps(['a', 'done'], ['b', 'done'])
    expect(stepChanges(before, [...before, ...steps(['c', 'done'], ['d', 'failed'])])).toEqual({
      joined: ['c', 'd'],
      failed: [],
      finished: [],
    })
  })

  it('keeps the timeline it first shows at rest', () => {
    expect(stepChanges([], steps(['a', 'done'], ['b', 'failed']))).toEqual({ joined: [], failed: [], finished: [] })
    const same = steps(['a', 'done'], ['b', 'failed'])
    expect(stepChanges(same, same)).toEqual({ joined: [], failed: [], finished: [] })
  })

  it('does not let steps taking the place of earlier ones arrive', () => {
    const before = steps(['folded', 'done'], ['last', 'done'])
    const opened = steps(['call-1', 'done'], ['call-2', 'done'], ['last', 'done'])
    expect(stepChanges(before, opened).joined).toEqual([])

    // A folded run usually ends its group: its calls take the last place.
    const endingFolded = steps(['first', 'failed'], ['folded', 'done'])
    const openedAtEnd = steps(['first', 'failed'], ['call-1', 'done'], ['call-2', 'done'])
    expect(stepChanges(endingFolded, openedAtEnd).joined).toEqual([])
  })

  it('shakes a step that fails and pops one that finishes, once', () => {
    const before = steps(['a', 'running'], ['b', 'running'], ['c', 'failed'])
    const after = steps(['a', 'failed'], ['b', 'done'], ['c', 'failed'])
    expect(stepChanges(before, after)).toEqual({ joined: [], failed: ['a'], finished: ['b'] })
    expect(stepChanges(after, after)).toEqual({ joined: [], failed: [], finished: [] })
  })
})

it('measures the added share of a change', () => {
  expect(diffShare(3, 1)).toBe(0.75)
  expect(diffShare(0, 4)).toBe(0)
  expect(diffShare(0, 0)).toBeNull()
})

it('keeps every activity motion still when the reader asks for reduced motion', () => {
  for (const component of ['AgentActions', 'ActivityArtifactCard']) {
    const source = readFileSync(new URL(`../src/components/${component}.vue`, import.meta.url), 'utf8')
    const style = source.slice(source.indexOf('<style'))
    const reduced = style.slice(style.indexOf('prefers-reduced-motion: reduce'))
    const animated = [...style.matchAll(/^\.([\w-]+)\s*\{[^}]*\b(?:animation|transition):/gm)].map(match => match[1]!)
    expect(animated.length, component).toBeGreaterThan(0)
    for (const name of animated)
      expect(reduced, `${component} .${name}`).toContain(`.${name}`)
  }
})
