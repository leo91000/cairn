import type { InjectionKey } from 'vue'
import type { ArtifactResolver } from './markdown-media'

export const inspectArtifact: InjectionKey<ArtifactResolver> = Symbol('inspectArtifact')
export const attachToDraft: InjectionKey<() => ((file: File) => boolean) | undefined> = Symbol('attachToDraft')

export interface HunkReview {
  decision?: 'accept' | 'reject'
  note?: string
}

export interface InspectionState {
  focus?: string
  through?: number
  toggled?: string[]
  reviews?: Record<string, HunkReview>
  review?: boolean
  width?: number
  height?: number
  end?: number
  query?: string
}

export interface InspectionEntry {
  id: string
  label: string
  text?: string
  before?: string
  after?: string
  mode?: string
  depth?: number
  hint?: string
  previous?: string
  inRange?: boolean
  copy?: string
  evidence?: string
  count?: number
  related?: InspectionEntry[]
  at?: number
  source?: string
  folded?: boolean
}

export interface Inspection {
  kind: 'sourceTree' | 'diff' | 'logs' | 'json' | 'media' | 'visual' | 'upload'
  id: string
  label: string
  disabled?: boolean
  value: InspectionState
  inspect: {
    controls: {
      field: string
      value: string | number
      min?: number
      max?: number
      options?: string[]
    }[]
    entries: InspectionEntry[]
    selection?: string
    review?: string
    symbols?: { id: string, label: string }[]
    breadcrumb?: string
    tree?: { path: string, parts: string[] }[]
    source?: string
    artifact?: string
    before?: string
    mode?: string
    zoom?: number
    panX?: number
    panY?: number
    split?: number
    cues?: { at: number, text: string }[]
    start?: number
    end?: number
    page?: number
    region?: {
      x: number
      y: number
      width: number
      height: number
    }
  }
}

export const inspectionLabels: Record<string, string> = {
  query: 'Search',
  through: 'Through line',
  mode: 'Display',
  split: 'Split',
  severity: 'Severity',
  attempt: 'Attempt',
  from: 'From time',
  to: 'Until time',
  file: 'File',
  start: 'Clip start (s)',
  end: 'Clip end (s)',
  page: 'PDF page',
  zoom: 'Zoom %',
  panX: 'Pan horizontally',
  panY: 'Pan vertically',
  image: 'Image for reply',
  x: 'Left %',
  y: 'Top %',
  width: 'Width %',
  height: 'Height %',
  note: 'Region note',
}

export function inspectionEdit(state: InspectionState, field: string, value: unknown): InspectionState {
  const next = { ...state, [field]: value }
  if (field === 'file' || field === 'focus') {
    delete next.through
    if (field === 'file')
      delete next.focus
  }

  if (field === 'start')
    delete next.end
  if (field === 'x' && next.width)
    next.width = Math.min(next.width, 100 - Number(value))
  if (field === 'y' && next.height)
    next.height = Math.min(next.height, 100 - Number(value))
  if (field === 'reviews')
    delete next.review
  return next
}
