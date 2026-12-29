import { expect, it } from 'vitest'
import { validFieldReference } from '../src/secret-references'

it.each([
  'op://demo/site/password',
  'op://team vault/site/section/one-time password?attribute=otp',
])('allows a manually entered reference for live validation, case %#', (reference) => {
  expect(validFieldReference(reference)).toBe(true)
})

it.each([
  'ordinary text',
  'op://demo/site',
  'op://demo//field',
  'op://demo/site/password?unknown',
  'op://demo/site/ghp_0123456789abcdefghij',
  'op://demo/site/⟦hidden⟧',
  'op://demo/site/field\n',
  'op://demo/site/field#hash',
  `op://demo/site/${'é'.repeat(1000)}`,
])('rejects invalid input before sending a verification request, case %#', (reference) => {
  expect(validFieldReference(reference)).toBe(false)
})
