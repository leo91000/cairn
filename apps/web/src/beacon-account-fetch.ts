export function beaconAccountFetch(path: string, options?: RequestInit) {
  return fetch(path, { ...options, referrerPolicy: 'origin' })
}
