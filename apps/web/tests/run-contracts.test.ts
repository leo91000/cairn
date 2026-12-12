import Ajv from 'ajv'
import addFormats from 'ajv-formats'
import { expect, it } from 'vitest'
import wire from '../../../packages/contracts/generated/run-wire.json'
import { contractSchema } from '../../../packages/contracts/schema'

it('qualifies execution lifecycle states and retry wire values', () => {
  const ajv = new Ajv({ useDefaults: true, strict: false })
  addFormats(ajv)
  const state = ajv.compile(contractSchema('ExecutionState'))
  const retry = ajv.compile(contractSchema('Retry'))
  for (const value of wire.states)
    expect(state(value), JSON.stringify(state.errors)).toBe(true)
  for (const value of wire.retries)
    expect(retry(value), JSON.stringify(retry.errors)).toBe(true)
})
