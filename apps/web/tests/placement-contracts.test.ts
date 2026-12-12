import Ajv from 'ajv'
import addFormats from 'ajv-formats'
import { expect, it } from 'vitest'
import { contractSchema } from '../../../packages/contracts/schema'
import corpus from '../../../tests/fixtures/placement-contracts.json'

it('qualifies placement commands and every exclusive lifecycle state against Rust schemas', () => {
  const ajv = new Ajv({ strict: false })
  addFormats(ajv)
  const allocation = ajv.compile(contractSchema('ExecutionResources'))
  const budget = ajv.compile(contractSchema('NodeResources'))
  for (const value of corpus.allocations) {
    expect(allocation(value), JSON.stringify(allocation.errors)).toBe(true)
    expect(budget(value), JSON.stringify(value)).toBe(false)
  }

  const view = ajv.compile(contractSchema('ExclusiveReservation'))
  const status = ajv.compile(contractSchema('ExclusiveStatusOutput'))
  expect(status({ reservations: corpus.views }), JSON.stringify(status.errors)).toBe(true)
  expect(status(corpus.views)).toBe(false)
  expect(status({ reservations: Array.from({ length: 21 }).fill(corpus.views[0]) })).toBe(false)
  const move = ajv.compile(contractSchema('MoveToNodeInput'))
  const operation = ajv.compile(contractSchema('NodeMoveOperation'))
  for (const value of corpus.moveOperations)
    expect(operation(value), JSON.stringify(operation.errors)).toBe(true)
  for (const value of corpus.invalidMoveOperations)
    expect(operation(value), JSON.stringify(value)).toBe(false)
  const acquire = ajv.compile(contractSchema('AcquireExclusiveInput'))
  for (const value of corpus.views)
    expect(view(value), JSON.stringify(view.errors)).toBe(true)
  for (const value of corpus.moves)
    expect(move(value), JSON.stringify(move.errors)).toBe(true)
  for (const value of corpus.invalidMoves)
    expect(move(value), JSON.stringify(value)).toBe(false)
  for (const value of corpus.acquisitions)
    expect(acquire(value), JSON.stringify(acquire.errors)).toBe(true)
  for (const value of corpus.invalidAcquisitions)
    expect(acquire(value), JSON.stringify(value)).toBe(false)
})
