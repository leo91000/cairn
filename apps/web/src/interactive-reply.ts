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
}

export interface DataRow {
  id: string
  cells: (string | number | null)[]
}

export interface TableState {
  query?: string
  sort?: string
  descending?: boolean
  selected?: string[]
  filter?: { column: string, value: string }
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
  plot?: 'bar' | 'stacked' | 'line' | 'area' | 'scatter' | 'sparkline'
}

export interface Field extends Base {
  kind: 'toggle' | 'checkbox' | 'input' | 'textarea' | 'number' | 'slider' | 'radio' | 'select' | 'segmented' | 'multi'
  value: boolean | string | number | string[] | null
  options?: { id: string, label: string, recommended?: boolean }[]
  min?: number
  max?: number
  step?: number
  unit?: string
  required?: boolean
}

export type ReplyNode = Field | Dataset | (Base & (
  | { kind: 'stack' | 'row' | 'wrap' | 'grid' | 'card' | 'details' | 'tabs', children: ReplyNode[], columns?: number }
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

export type ReplyValues = Record<string, Field['value'] | TableState>

interface Preview {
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
  change: (key: string, value: ReplyValues[string]) => void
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

export function evaluateReply(source: string, values: ReplyValues, options: { previous?: string, disabled?: string[], memo?: object } = {}): Preview | { error: string, summary?: string } {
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
