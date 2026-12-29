import { apiOnce } from './api'
import { redactSecrets } from './sensitive-text'

// The server checks grants, provider availability and the same field syntax.
// Reject accidental values locally before initiating a verification request.
export function validFieldReference(reference: string) {
  if (!reference.startsWith('op://') || reference.length > 2000 || reference.includes('⟦hidden') || redactSecrets(reference) !== reference)
    return false
  const path = reference.slice(5).replace(/\?attribute=otp$/, '')
  const parts = path.split('/')
  return (parts.length === 3 || parts.length === 4)
    && parts.every(part => !!part.trim()) && !/[?#\p{Cc}]/u.test(path)
    && new TextEncoder().encode(reference).length <= 2000
}

export interface FieldReference {
  accountId: string
  reference: string
}

export interface CheckedReference extends FieldReference {
  verification: string
}

export interface SavedReference extends FieldReference {
  profileId: string
  revision: string
  name: string
  dependencies: { chatId: string, requestId: string }[]
}

export interface ReferenceCatalog {
  accounts: { id: string, name: string }[]
  profiles: SavedReference[]
}

export interface ReferenceOption {
  id: string
  name: string
  reference?: string
}

export interface SecretRequest {
  requestId: string
  origin: string
  selector: string
  expiresAt: number
  status: 'pending' | 'approved' | 'withdrawn' | 'denied' | 'revoked' | 'consumed' | 'expired'
}

type ReferenceAction
  = | { action: 'list' }
    | {
      action: 'browse'
      accountId: string
      vault?: string
      item?: string
    }
    | ({ action: 'validate' } & FieldReference)
    | ({
      action: 'save'
      name: string
      profileId?: string
      revision?: string
    } & CheckedReference)
    | { action: 'delete', profileId: string, revision: string }

export function references<T = void>(agentId: string, input: ReferenceAction, signal?: AbortSignal) {
  return apiOnce<T>('/secret-references', {
    method: 'POST',
    body: JSON.stringify({ agentId, ...input }),
    signal,
  })
}

export type ConsentSource = CheckedReference | (Pick<SavedReference, 'profileId' | 'revision'> & { verification: string })

type RequestAction
  = | { action: 'list' }
    | { action: 'deny' | 'revoke', requestId: string }
    | ({ action: 'approve', requestId: string } & ConsentSource)

export function requests<T = void>(chatId: string, input: RequestAction, signal?: AbortSignal) {
  return apiOnce<T>('/secret-requests', {
    method: 'POST',
    body: JSON.stringify({ chatId, ...input }),
    signal,
  })
}
