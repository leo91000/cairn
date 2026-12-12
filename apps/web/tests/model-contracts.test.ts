import Ajv from 'ajv'
import { expect, it } from 'vitest'
import { contractSchema } from '../../../packages/contracts/schema'
import corpus from '../../../tests/fixtures/model-contracts.json'

it('qualifies shared model catalogs and closed provider commands', () => {
  const ajv = new Ajv({ strict: false, useDefaults: true })
  const catalog = ajv.compile(contractSchema('ModelCatalog'))
  const input = ajv.compile(contractSchema('ListModelsInput'))
  for (const value of corpus.catalogs)
    expect(catalog(structuredClone(value)), JSON.stringify(catalog.errors)).toBe(true)
  for (const value of corpus.inputs)
    expect(input(structuredClone(value)), JSON.stringify(input.errors)).toBe(true)
  for (const value of corpus.invalidInputs)
    expect(input(value)).toBe(false)
})
