import type { SelectOption } from './select'
import { beaconAccountFetch } from './beacon-account-fetch'
import { beaconOrigin } from './beacon-location'

export interface BeaconInstallation {
  id: string
  slug?: string
  name: string
  role: 'owner' | 'member'
  online: boolean
  updateRequired: boolean
}

export interface AccountSession {
  authenticated: boolean
  account: { id: string, email: string } | null
  csrf: string | null
  installations: BeaconInstallation[]
}

export const signedOutSession: AccountSession = {
  authenticated: false,
  account: null,
  csrf: null,
  installations: [],
}

export interface DeviceReview {
  code: string
  name: string
  fingerprint: string
  confirmation: string
}

export const INSTALLATION_INSTRUCTIONS = 'This code expires in 10 minutes. Run this command on your Linux x86-64 machine. No domain, certificate, incoming port or S3 setup is needed.'

export function formatInstallationCommand(claimCode: string) {
  const quote = (value: string) => `'${value.replaceAll('\'', '\'"\'"\'')}'`
  return `curl -fsSL ${quote(`${beaconOrigin}/install.sh`)} | sudo bash -s -- --claim-code ${quote(claimCode)}`
}

export function installationStatus(value: { online: boolean, updateRequired: boolean }) {
  if (value.updateRequired)
    return 'Mise à jour nécessaire'
  return value.online ? 'Online' : 'Offline'
}

export function buildInstallationOptions(installations: BeaconInstallation[]): SelectOption[] {
  return installations.map(item => ({
    value: item.id,
    label: item.name,
    description: item.role === 'owner' ? 'Owner' : 'Member',
    keywords: [installationStatus(item)],
    status: {
      label: installationStatus(item),
      tone: item.updateRequired ? 'warning' : item.online ? 'success' : 'muted',
    },
  }))
}

export async function beaconAccountRequest(route: string, csrf: string, body?: unknown) {
  const response = await beaconAccountFetch(`/api/account/${route}`, {
    method: body === undefined ? 'GET' : 'POST',
    credentials: 'same-origin',
    headers: { 'Content-Type': 'application/json', 'X-CSRF-Token': csrf },
    body: body === undefined ? undefined : JSON.stringify(body),
  })
  if (response.status === 204)
    return
  if (route === 'session' && response.status === 401)
    return signedOutSession

  const text = await response.text()
  const value = text ? JSON.parse(text) : undefined
  if (!response.ok)
    throw new Error(value?.error || 'Unable to reach Cairn. Please try again.')
  return value
}

export async function beaconInstallationRequest(route: string, csrf: string, body?: unknown, method: 'POST' | 'DELETE' = 'POST') {
  const response = await fetch(`/api/installations/${route}`, {
    method,
    credentials: 'same-origin',
    headers: { 'Content-Type': 'application/json', 'X-CSRF-Token': csrf },
    body: body === undefined ? undefined : JSON.stringify(body),
  })
  if (response.status === 204)
    return
  const value = await response.json()
  if (!response.ok)
    throw new Error(value.error || 'Unable to update the installation.')
  return value
}
