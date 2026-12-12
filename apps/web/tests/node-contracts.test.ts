import Ajv from 'ajv'
import addFormats from 'ajv-formats'
import { expect, it } from 'vitest'
import { contractSchema } from '../../../packages/contracts/schema'
import corpus from '../../../tests/fixtures/node-contracts.json'

it('qualifies current node inventory, native observation, configuration and resource bounds', () => {
  const ajv = new Ajv({ strict: false })
  addFormats(ajv)
  const view = ajv.compile(contractSchema('ExecutionNode'))
  const command = ajv.compile(contractSchema('UpdateNodeInput'))
  for (const value of corpus.views)
    expect(view(value), JSON.stringify(view.errors)).toBe(true)
  for (const value of corpus.commands)
    expect(command(value), JSON.stringify(command.errors)).toBe(true)
  for (const value of corpus.invalidCommands)
    expect(command(value), JSON.stringify(value)).toBe(false)
})
