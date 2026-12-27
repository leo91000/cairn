import type { NodeHealthState } from '../../../packages/contracts/nodes'

export const nodeHealthTones: Record<NodeHealthState, string> = {
  ready: 'bg-success/12 text-success',
  full: 'bg-warning-surface text-warning',
  busy: 'bg-warning-surface text-warning',
  updating: 'bg-warning-surface text-warning',
  setup: 'bg-warning-surface text-warning',
  reserved: 'bg-power-surface text-power',
  paused: 'bg-hover text-muted',
  revoked: 'bg-hover text-muted',
  attention: 'bg-coral-soft text-danger',
  offline: 'bg-coral-soft text-danger',
}
