import Ajv from 'ajv'
import addFormats from 'ajv-formats'
import { expect, it } from 'vitest'
import stateSchema from '../../../packages/contracts/generated/ExecutionState.json'
import retrySchema from '../../../packages/contracts/generated/Retry.json'
import wire from '../../../packages/contracts/generated/run-wire.json'

it('qualifies execution lifecycle states and retry wire values', () => {
  const ajv = new Ajv({ useDefaults: true, strict: false })
  addFormats(ajv)
  const state = ajv.compile(stateSchema)
  const retry = ajv.compile(retrySchema)
  for (const value of wire.states)
    expect(state(value), JSON.stringify(state.errors)).toBe(true)
  for (const value of wire.retries)
    expect(retry(value), JSON.stringify(retry.errors)).toBe(true)
})
