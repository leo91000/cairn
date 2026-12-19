import { notify } from './api'
import { Copy, Maximize2, X } from './icons'
import { iconBase } from './ui'

// Quote every field, including embedded lines, and neutralise spreadsheet formulas.
export function tableCsv(rows: string[][]) {
  return rows.map(row => row.map((field) => {
    const safe = /^\s*[=+@＝＋－＠-]/.test(field) ? `'${field}` : field
    return `"${safe.replaceAll('"', '""')}"`
  }).join(',')).join('\r\n')
}

function button(label: string, icon: string) {
  const action = document.createElement('button')
  action.type = 'button'
  action.title = label
  action.setAttribute('aria-label', label)
  const glyph = document.createElement('i')
  glyph.className = `${iconBase} ${icon}`
  glyph.setAttribute('aria-hidden', 'true')
  action.append(glyph)
  return action
}

// Register controls after sanitization. Raw HTML cannot opt into clipboard actions.
const grids = new WeakSet<Element>()

export function prepareReplyTables(container: HTMLElement, marker: string) {
  for (const scroll of container.querySelectorAll('.markdown-table')) {
    const table = scroll.firstElementChild
    if (!(table instanceof HTMLTableElement) || !table.hasAttribute(marker) || !table.tHead?.rows[0]?.cells.length)
      continue
    table.removeAttribute(marker)
    // Keep an image label even if its preview subsequently fails or becomes a video.
    for (const cell of table.querySelectorAll('td,th')) {
      if (!cell.querySelector('img,span'))
        continue
      const copy = cell.cloneNode(true) as HTMLElement
      for (const img of copy.querySelectorAll('img'))
        img.replaceWith(img.alt)
      cell.setAttribute('data-export', copy.textContent)
    }

    const grid = document.createElement('div')
    grid.className = 'reply-grid'
    const tools = document.createElement('div')
    tools.className = 'grid-actions'
    tools.append(button('Copy CSV', Copy), button('Expand table', Maximize2))
    scroll.replaceWith(grid)
    grid.append(tools, scroll)
    grids.add(grid)
  }
}

function widths(table: HTMLTableElement) {
  const header = table.tHead!.rows[0]!
  // Sample once. Subsequent fragments must not shift a column under the finger.
  const weights = Array.from(header.cells, (cell, i) => {
    const length = Math.max(cell.textContent.length, table.rows[1]?.cells[i]?.textContent.length ?? 0)
    return Math.max(9, Math.min(24, length + 2))
  })
  const total = weights.reduce((sum, weight) => sum + weight, 0)
  return weights.map(weight => `${100 * weight / total}%`)
}

export class ReplyTables {
  constructor(private reconcile: (element: HTMLElement, next: HTMLElement, animate: boolean) => void) {}
  private panels = new Map<HTMLElement, () => void>()
  private sizes = new WeakMap<HTMLTableElement, string[]>()
  private picked = new WeakMap<HTMLTableElement, number>()
  private modal?: { original: HTMLElement, dialog: HTMLDialogElement, grid: HTMLElement }
  private viewport?: HTMLElement
  private resize = new ResizeObserver(() => this.position())

  private position = () => {
    for (const panel of this.panels.keys()) {
      const area = panel.lastElementChild as HTMLElement
      const { scrollLeft, scrollWidth, clientWidth } = area
      panel.classList.toggle('more-left', scrollLeft > 1)
      panel.classList.toggle('more-right', scrollWidth - clientWidth - scrollLeft > 1)
      const table = area.firstElementChild as HTMLTableElement
      const weights = this.sizes.get(table)!
      // Fit a whole number of compact columns on phones, including at the far edge.
      const slots = Math.max(1, Math.floor(clientWidth / 84))
      const target = Math.ceil(clientWidth / slots * weights.length)
      table.style.minWidth = `${target}px`
      const head = table.tHead
      if (!head || panel === this.modal?.grid)
        continue
      const top = this.viewport?.getBoundingClientRect().top ?? 0
      const shift = Math.min(top - table.getBoundingClientRect().top, table.offsetHeight - head.offsetHeight)
      head.style.transform = shift > 0 ? `translateY(${shift}px)` : ''
    }
  }

  // Restore canonical HTML before comparing sanitized snapshots.
  reset() {
    this.viewport?.removeEventListener('scroll', this.position)
    this.resize.disconnect()
    for (const dispose of this.panels.values())
      dispose()
    this.panels.clear()
  }

  destroy() {
    this.reset()
    this.modal?.dialog.close()
    this.modal?.dialog.remove()
    this.modal = undefined
  }

  refresh(root: HTMLElement) {
    const originals = [...root.querySelectorAll<HTMLElement>('.reply-grid')].filter(grid => grids.has(grid))
    if (this.modal && !originals.includes(this.modal.original))
      this.destroy()
    if (!originals.length)
      return

    this.viewport = root.closest<HTMLElement>('.activity-scroll') ?? undefined
    this.viewport?.addEventListener('scroll', this.position, { passive: true })
    for (const grid of originals) {
      if (grid === this.modal?.original) {
        const expanded = this.modal.grid
        const pane = expanded.lastElementChild!
        const original = grid.lastElementChild!.firstElementChild as HTMLTableElement
        const next = document.createElement('div')
        next.append(original.cloneNode(true))
        this.reconcile(pane as HTMLElement, next, root.hasAttribute('data-streaming') && !matchMedia('(prefers-reduced-motion: reduce)').matches)
        const copy = pane.firstElementChild as HTMLTableElement
        this.picked.set(copy, this.picked.get(original) ?? -1)
        this.sizes.set(copy, this.sizes.get(original) ?? widths(original))
        this.attach(expanded, original)
      }

      this.attach(grid)
    }

    this.position()
  }

  private attach(grid: HTMLElement, original?: HTMLTableElement) {
    const controls = grid.firstElementChild!
    const area = grid.lastElementChild as HTMLElement
    const table = area.firstElementChild as HTMLTableElement
    const head = table.tHead!
    const cells = [...head.rows[0]!.cells]
    const styles = [table, head, ...cells].map(el => [el, el.getAttribute('style')] as const)
    const sizes = this.sizes.get(table) ?? widths(table)
    this.sizes.set(table, sizes)
    const controller = new AbortController()
    const { signal } = controller
    const mark = (index: number) => {
      const picked = table.querySelector('.row-picked')
      picked?.classList.remove('row-picked')
      if (picked?.className === '')
        picked.removeAttribute('class')
      table.rows[index]?.classList.add('row-picked')
      this.picked.set(table, index)
    }

    mark(this.picked.get(table) ?? -1)
    cells.forEach((cell, index) => {
      cell.style.width = sizes[index] ?? ''
    })
    area.addEventListener('scroll', this.position, { passive: true, signal })
    this.resize.observe(area)
    this.resize.observe(table)

    table.addEventListener('click', (event) => {
      if (!(event.target instanceof Element) || event.target.closest('a,button,input') || !getSelection()?.isCollapsed)
        return
      const row = event.target.closest('tbody tr')
      if (row instanceof HTMLTableRowElement && row.closest('table') === table) {
        const index = this.picked.get(table) === row.rowIndex ? -1 : row.rowIndex
        mark(index)
        if (original)
          this.picked.set(original, index)
      }
    }, { signal })
    controls.firstElementChild!.addEventListener('click', async () => {
      const csv = tableCsv([...table.rows].map(row => [...row.cells].map(cell => cell.getAttribute('data-export') ?? cell.textContent)))
      try {
        await navigator.clipboard.writeText(csv)
        notify('Table copied as CSV')
      }
      catch { notify('Clipboard unavailable. Select the table to copy it.') }
    }, { signal })

    if (!original) {
      controls.lastElementChild!.addEventListener('click', () => {
        const root = grid.closest<HTMLElement>('.markdown')!
        const dialog = document.createElement('dialog')
        dialog.className = 'reply-overlay activity-message'
        dialog.setAttribute('aria-label', 'Expanded table')
        const expanded = document.createElement('div')
        expanded.className = 'reply-grid'
        const tools = controls.cloneNode(true) as HTMLElement
        const close = button('Close table', X)
        tools.lastElementChild!.replaceWith(close)
        close.addEventListener('click', () => dialog.close())
        expanded.append(tools, area.cloneNode(false))
        const body = document.createElement('div')
        body.className = 'markdown'
        body.append(expanded)
        dialog.append(body)
        root.parentElement!.append(dialog)
        this.modal = { original: grid, dialog, grid: expanded }
        dialog.addEventListener('close', () => {
          dialog.remove()
          if (this.modal?.dialog === dialog) {
            this.modal = undefined
            this.reset()
            this.refresh(root)
          }
        })
        this.reset()
        dialog.showModal()
        this.refresh(root)
        close.focus()
      }, { signal })
    }

    this.panels.set(grid, () => {
      controller.abort()
      grid.classList.remove('more-left', 'more-right')
      const picked = table.querySelector('.row-picked')
      picked?.classList.remove('row-picked')
      if (picked?.className === '')
        picked.removeAttribute('class')
      for (const [el, style] of styles) {
        if (style === null) {
          el.getAttribute('style')
          el.removeAttribute('style')
        }
        else {
          el.setAttribute('style', style)
        }
      }
    })
  }
}
