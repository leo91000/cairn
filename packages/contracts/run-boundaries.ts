/** Temporary node-domain payload references for the generated run view (A9/A10). */
export interface RunStorage {
  mode: string
  waitingFor?: string | null
  localBytes?: number
  freeBytes?: number
  reserveBytes?: number
}
