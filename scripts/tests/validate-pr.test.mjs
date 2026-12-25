import {
  describe,
  expect,
  it,
  vi,
} from 'vitest'
import { runPlan, validationPlan } from '../ci/validate-pr.mjs'

describe('pR validation', () => {
  it('defaults to the full core and validates all suite names before running anything', () => {
    expect(validationPlan([]).map(suite => suite.name)).toEqual(['quality', 'contracts', 'rust', 'backend'])
    expect(() => validationPlan(['quality', 'typo'])).toThrow('Unknown validation suite')
    expect(() => validationPlan(['toString'])).toThrow('Unknown validation suite')
    expect(validationPlan(['all', 'android']).map(suite => suite.name)).toEqual(['quality', 'contracts', 'rust', 'backend', 'deploy', 'android', 'browser'])
  })

  it('stops at the first failed or interrupted command without reporting later suites as passed', () => {
    for (const result of [{ status: 2 }, { status: null, signal: 'SIGTERM' }, { error: new Error('missing executable') }]) {
      const run = vi.fn().mockReturnValue(result)
      expect(() => runPlan(validationPlan(['quality', 'backend']), run)).toThrow()
      expect(run).toHaveBeenCalledOnce()
    }
  })

  it('uses the isolated backend launcher for normal and documentation tests', () => {
    const run = vi.fn().mockReturnValue({ status: 0 })
    runPlan(validationPlan(['backend']), run)
    expect(run.mock.calls).toEqual([['pnpm', ['test:backend']], ['pnpm', ['test:backend', '--doc']]])
  })
})
