// Presentation helpers shared by interactive replies and their workspace. Decorative only:
// every icon is aria-hidden and every accessible name stays the item's text.
import type { ReplyNode } from './interactive-reply'

const tones: Record<string, string> = {
  ok: 'reply-tone-ok',
  warn: 'reply-tone-warn',
  sun: 'reply-tone-sun',
  danger: 'reply-tone-danger',
  info: 'reply-tone-info',
  sky: 'reply-tone-sky',
}

export function toneClass(tone: string | undefined, fallback = 'sky') {
  return tones[tone ?? ''] ?? tones[fallback]!
}

export const seriesCount = 5
export const seriesColor = (i: number) => `var(--color-series-${((i % seriesCount) + seriesCount) % seriesCount})`
export const onSeriesColor = (i: number) => `var(--color-on-series-${((i % seriesCount) + seriesCount) % seriesCount})`
// Tinted chips that pair with each series colour: sky, peach, mint, lilac, sun.
const seriesTones = ['sky', 'danger', 'ok', 'info', 'sun']
export const seriesTone = (i: number) => toneClass(seriesTones[i % seriesCount])

// A stable colour per author and initials from the last segment of the actor name.
export function avatar(who: string) {
  let hash = 0
  for (const char of who)
    hash = (hash * 31 + char.codePointAt(0)!) >>> 0
  const last = who.split(/[:·]/).map(part => part.trim()).filter(Boolean).at(-1) ?? who
  const text = /^agent:/i.test(who) ? '🤖' : Array.from(last).slice(0, 2).join('').toUpperCase() || '?'
  return { text, background: seriesColor(hash % seriesCount), color: onSeriesColor(hash % seriesCount) }
}

const layouts = ['stack', 'row', 'wrap', 'grid', 'card', 'details', 'steps', 'tabs']

function firstLeaf(nodes: ReplyNode[]): ReplyNode | undefined {
  for (const node of nodes) {
    if (layouts.includes(node.kind) && 'children' in node) {
      const leaf = firstLeaf(node.children as ReplyNode[])
      if (leaf)
        return leaf
      continue
    }

    if (!['divider', 'spacer', 'heading', 'text'].includes(node.kind))
      return node
  }

  return nodes[0]
}

// The summary badge reflects the block's first meaningful node.
export function replyIcon(nodes: ReplyNode[] | undefined) {
  const node = nodes && firstLeaf(nodes)
  if (!node)
    return '✨'
  const format = 'format' in node ? node.format : undefined
  if (format === 'rank')
    return '✅'
  if (format === 'gallery')
    return '🖼'
  switch (node.kind) {
    case 'input':
    case 'textarea':
    case 'select':
    case 'radio':
    case 'multi':
    case 'segmented':
    case 'checkbox':
    case 'repeat':
      return '📝'
    case 'slider':
    case 'number':
      return '🎚'
    case 'toggle':
      return '🔀'
    case 'bar':
    case 'metric':
    case 'progress':
      return '📊'
    case 'chart':
      return '📈'
    case 'table':
      return 'plot' in node && node.plot ? '📈' : '🗂'
    case 'map':
      return '🗺'
    case 'trace':
      return '⏱'
    case 'machine':
      return '🔁'
    case 'media':
    case 'visual':
    case 'upload':
      return '🖼'
    case 'sourceTree':
    case 'diff':
    case 'logs':
    case 'json':
    case 'code':
      return '🔍'
    default:
      return '✨'
  }
}
