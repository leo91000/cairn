import { createRenderer, markRaw } from 'vue'

export interface HostNode {
  tag: string
  props: Record<string, any>
  children: HostNode[]
  parent?: HostNode
}

export function node(tag = ''): HostNode {
  return markRaw({ tag, props: {}, children: [] })
}

export const renderer = createRenderer<HostNode, HostNode>({
  createElement: tag => node(tag),
  createText: () => node(),
  createComment: () => node(),
  setText: () => {},
  setElementText: () => {},
  patchProp: (element, key, _, next) => {
    element.props[key] = next
  },
  parentNode: child => child.parent ?? null,
  nextSibling: child => child.parent?.children[child.parent.children.indexOf(child) + 1] ?? null,
  insert: (child, parent, anchor) => {
    child.parent = parent
    const index = anchor ? parent.children.indexOf(anchor) : parent.children.length
    parent.children.splice(index, 0, child)
  },
  remove: (child) => {
    const parent = child.parent
    if (parent) {
      parent.children.splice(parent.children.indexOf(child), 1)
      delete child.parent
    }
  },
})
