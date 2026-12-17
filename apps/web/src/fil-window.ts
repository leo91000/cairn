import type { Ref } from 'vue'
import type { FilItem } from './signal'
import {
  computed,
  onBeforeUnmount,
  ref,
  watch,
} from 'vue'

interface Row {
  item: FilItem
  nested: boolean
  depth?: number
}

interface Section {
  key: string
  rows: Row[]
}

// Keep section controls in the tab order. Only rows outside the viewport become
// spacers, including the gaps around a focused control or an open conversation.
const overscan = 420

function rowAt(offsets: number[], position: number) {
  let lo = 0
  let hi = offsets.length - 1
  while (lo < hi) {
    const mid = (lo + hi) >>> 1
    if (offsets[mid + 1]! <= position)
      lo = mid + 1
    else
      hi = mid
  }

  return lo
}

export function filLayout<T extends Section>(sections: T[], heights: Map<string, number>) {
  let top = 0
  return sections.map((section) => {
    top += heights.get(section.key) ?? 34
    const offsets = [top]
    const indexes = new Map<string, number>()
    for (const [index, { item, nested, depth }] of section.rows.entries()) {
      indexes.set(item.key, index)
      const extra = Number(!!item.requester && (!nested || (depth ?? 0) > 1)) + Number(!!item.originRule) + Number(item.wakeAt !== undefined)
      top += heights.get(item.key) ?? 57 + 17 * extra
      offsets.push(top)
    }

    return { section, offsets, indexes }
  })
}

export function visibleFil<T extends Section>(layout: ReturnType<typeof filLayout<T>>, top: number, height: number, pins: (string | undefined | null)[], filId: string) {
  return layout.map(({ section, offsets, indexes }) => {
    const count = section.rows.length
    const first = count <= 48 ? 0 : rowAt(offsets, top - overscan)
    const end = count <= 48 ? count : Math.min(count, rowAt(offsets, top + height + overscan) + 1)
    const visible = new Set<number>()
    for (let i = first; i < end; i++)
      visible.add(i)
    for (const key of pins) {
      const index = key ? indexes.get(key) : undefined
      if (index !== undefined)
        visible.add(index)
    }

    let previous = 0
    const windowRows = [...visible].sort((a, b) => a - b).map((index) => {
      const gap = offsets[index]! - offsets[previous]!
      previous = index + 1
      const row = section.rows[index]!
      return { ...row, rowId: `${filId}-${row.item.key}`, gap }
    })
    return { ...section, windowRows, tail: offsets[count]! - offsets[previous]! }
  })
}

export function useFilWindow<T extends Section>(sections: Ref<T[]>, filId: string, pins: () => (string | undefined | null)[]) {
  const top = ref(0)
  const height = ref(window.innerHeight)
  const heights = new Map<string, number>()
  const revision = ref(0)
  const layout = computed(() => {
    void revision.value
    return filLayout(sections.value, heights)
  })

  const observer = new ResizeObserver((entries) => {
    let changed = false
    for (const entry of entries) {
      const element = entry.target as HTMLElement
      const key = element.dataset.filKey ?? element.dataset.filHeading
      const size = entry.borderBoxSize[0]?.blockSize ?? element.getBoundingClientRect().height
      if (key && size && heights.get(key) !== size) {
        heights.set(key, size)
        changed = true
      }
    }

    if (changed)
      revision.value++
  })
  onBeforeUnmount(() => observer.disconnect())
  watch(sections, () => {
    // Filters and live snapshots can replace an entire installation's worth of rows.
    if (heights.size > 20000)
      heights.clear()
  })

  function viewport(scroller: HTMLElement, list: HTMLElement) {
    if (!scroller.clientHeight)
      return
    top.value = scroller === list ? scroller.scrollTop : scroller.getBoundingClientRect().top - list.getBoundingClientRect().top
    height.value = scroller.clientHeight
  }

  return {
    viewport,
    measure: {
      mounted: (el: HTMLElement) => observer.observe(el),
      unmounted: (el: HTMLElement) => observer.unobserve(el),
    },
    rendered: computed(() => visibleFil(layout.value, top.value, height.value, pins(), filId)),
  }
}
