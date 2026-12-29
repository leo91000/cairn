import { apiOnce } from './api'

export interface FieldReference {
  accountId: string
  reference: string
}

export interface SavedReference extends FieldReference {
  profileId: string
  revision: string
  name: string
  dependencies: string[]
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
    } & FieldReference)
    | { action: 'delete', profileId: string, revision: string }

export function references<T = void>(agentId: string, input: ReferenceAction, signal?: AbortSignal) {
  return apiOnce<T>('/secret-references', {
    method: 'POST',
    body: JSON.stringify({ agentId, ...input }),
    signal,
  })
}

export type ConsentSource = FieldReference | Pick<SavedReference, 'profileId' | 'revision'>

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
