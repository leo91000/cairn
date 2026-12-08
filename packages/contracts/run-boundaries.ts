/** Temporary node-domain payload references for the generated run view (A9/A10). */
export interface RunStorage {
  /** `vm-image`: a Firecracker VM's local ext4 image; `native`: a native node's retained directory. */
  mode: 'vm-image' | 'native'
  waitingFor?: string | null
  localBytes?: number
  freeBytes?: number
  reserveBytes?: number
}
