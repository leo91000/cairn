import type { Inspection, InspectionState } from './reply-inspection'
import interactive from '../../../packages/interactive/reply.js'
import { clientPerformance } from './client-performance'

export interface ReplyBlock {
  id: string
  source: string
  summary: string
  pending?: boolean
}

export type ReplyPart = { text: string } | ReplyBlock

export interface Column {
  id: string
  label: string
  unit?: string
  type: 'number' | 'string'
  editable?: boolean
  min?: number
  max?: number
  required?: boolean
  formula?: unknown
}

export interface DataRow {
  id: string
  cells: (string | number | null)[]
}

export interface CellChange {
  row: string
  column: string
  value: string
}

export interface Aggregate {
  column: string
  by?: string
  pivot?: string
  op: string
  p?: number
}

export interface TableState {
  pending?: CellChange[]
  committed?: CellChange[]
  aggregate?: Aggregate
  zoom?: number
  hidden?: string[]
  drill?: boolean
  collapsed?: string[]
  trace?: boolean
  query?: string
  sort?: string
  descending?: boolean
  selected?: string[]
  filter?: { column: string, value: string | null }
}

interface Base {
  id: string
  label: string
  help?: string
  disabled?: boolean
  tone?: 'neutral' | 'accent' | 'warning'
}

export interface Dataset extends Base {
  kind: 'table' | 'chart'
  columns: Column[]
  rows: DataRow[]
  value: TableState
  source: string
  total: number
  plot?: string
  selected: string[]
  selection: string[]
  selectionId?: string
  locked?: boolean
  zone?: string
  toggleSeries?: boolean
  targetLine?: number
  annotations?: { row: string, label: string }[]
  related?: string[]
  critical?: string[]
  edges?: [string, string][]
  scene?: {
    height: number
    marks: [string, number, number, number, ...number[]][]
    labels: [number, number, string][]
    notes: string[]
    axis?: (string | number)[]
    scale?: number[]
  }
  review: (CellChange & { valid: boolean, before: string | number | null })[]
  analysis?: {
    spec: Aggregate
    total: number | null
    headings: DataRow['cells']
    groups: { key: string | number | null, cells: DataRow['cells'] }[]
  }
}

export interface Field extends Base {
  kind: 'toggle' | 'checkbox' | 'input' | 'textarea' | 'number' | 'slider' | 'radio' | 'select' | 'segmented' | 'multi'
  value: boolean | string | number | string[] | null
  options?: {
    id: string
    label: string
    recommended?: boolean
    caption?: string
    resource?: string
  }[]
  suggestions?: string[]
  format?: string
  min?: number
  max?: number
  step?: number
  unit?: string
  required?: boolean
}

export interface Repeating extends Base {
  kind: 'repeat'
  fields: { id: string, label: string, required?: boolean }[]
  min: number
  max: number
  value: Record<string, string>[]
}

export interface ExplorerState {
  focus?: string
  zoom?: number
  measure?: string
  hidden?: string[]
  mode?: string
}

export interface Explorer extends Base {
  kind: 'map' | 'trace' | 'machine'
  value: ExplorerState
  explorer: {
    source: string
    interval: number
    focus: string
    zoom: number
    selection: string
    layers?: string[]
    mode?: string
    resourceUnit?: string
    entries: {
      id: string
      label: string
      detail?: string
      caption?: string
      level?: number
      parent?: string
      logs?: string[]
      snippet?: string
      source?: string
      layer?: string
      shape?: string
      points?: number[][]
      next?: string[]
      // Spans keep their timing, and map features their measured distance in km.
      duration?: number
      resource?: number
      distance?: number
    }[]
    marks: {
      id: string
      shape: 'point' | 'path' | 'region' | 'bar'
      color: number
      count?: number
      xy: number[]
    }[]
  }
}

export type ReplyNode = Explorer | Repeating | (Base & Inspection) | Field | Dataset | (Base & (
  | { kind: 'stack' | 'row' | 'wrap' | 'grid' | 'card' | 'details' | 'steps' | 'tabs', children: ReplyNode[], columns?: number }
  | { kind: 'divider' | 'spacer' | 'text' | 'heading' | 'quote' | 'badge' | 'callout' | 'code' }
  | { kind: 'jump', target: string }
  | { kind: 'list', items: string[] }
  | {
    kind: 'metric' | 'bar' | 'progress'
    value: string | number | null
    max?: number
    unit?: string
    detail?: string
  }
))

export type ReplyValues = Record<string, ExplorerState | Repeating['value'] | InspectionState | Field['value'] | TableState>

export interface Preview {
  discarded?: string[]
  review: string
  questionId?: string
  questionField?: string
  revision: string
  explanation: string
  memo?: object
  id: string
  summary: string
  nodes: ReplyNode[]
  values: ReplyValues
  errors: Record<string, string>
  draft: string
  valid: boolean
}

export interface ReplyActions {
  ask: (selection: string) => void
  summary: () => string
  /** An automatic change (explorer playback) is neither an undo step nor a new selection. */
  change: (key: string, value: ReplyValues[string], automatic?: boolean) => void
  raw: (key: string) => ReplyValues[string] | undefined
  jump: (key: string) => void
}

export function replyParts(text: string): ReplyPart[] {
  if (text.includes('```cairn-ui')) {
    const { parts } = JSON.parse(interactive(JSON.stringify({ text })))
    if (parts)
      return parts
  }

  return [{ text }]
}

/** Copy authored prose and summaries, independent of the current viewer's edits. */
export function replySnapshot(text: string): string {
  return text.includes('```cairn-ui') ? JSON.parse(interactive(JSON.stringify({ text }))).snapshot ?? text : text
}

export function evaluateReply(source: string, values: ReplyValues, options: {
  reconcile?: boolean
  previous?: string
  disabled?: string[]
  memo?: object
} = {}): Preview | { error: string, summary?: string } {
  // Use the existing opt-in Markdown timing counters. No labels or edits are recorded.
  const finish = clientPerformance.begin('MARKDOWN')
  const result = JSON.parse(interactive(JSON.stringify({ source, values, ...options })))
  finish?.('error' in result ? 'error' : 'ok')
  return result
}

export function columnTitle(col: Column) {
  return [col.label, col.unit].filter(Boolean).join(' · ')
}

export function toggleOption(selected: string[] = [], id: string) {
  return selected.includes(id) ? selected.filter(value => value !== id) : [...selected, id]
}

const replyNumbers = new Intl.NumberFormat(undefined, { maximumFractionDigits: 6 })

export function displayValue(value: number | string | null | undefined) {
  return typeof value === 'number' ? replyNumbers.format(value) : value ?? '—'
}

// Process-local totals only. Never put documents, values or IDs in diagnostics.
const events = {
  repaired: 0,
  invalid: 0,
  unsupported: 0,
  stale: 0,
  pending: 0,
  cancelled: 0,
  accepted: 0,
  rejected: 0,
  drafted: 0,
}
export function countReplyEvent(event: keyof typeof events) {
  events[event]++
}

export function replyEventCounts() {
  return { ...events }
}
