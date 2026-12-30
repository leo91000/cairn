import type { ChatAttachment } from '../../../packages/contracts/chats'
import { isImage } from './attachments'

// The recipient sees all images in attachment order, including reused ones.
export function imageOrdinal(attachments: readonly Pick<ChatAttachment, 'id' | 'kind' | 'mediaType' | 'name'>[], id: string) {
  return attachments.filter(isImage).findIndex(item => item.id === id) + 1
}

export interface Region {
  x: number
  y: number
  width: number
  height: number
}

export interface Mark extends Region {
  tool: 'Highlight' | 'Redact' | 'Crop'
}

export interface VisualSource {
  file: File
  id?: string
  elements?: Region[]
}

export interface LiveFrame {
  jpeg: string
  elements?: Region[]
}

export function liveSource(frame: LiveFrame): VisualSource {
  const bytes = Uint8Array.from(atob(frame.jpeg), character => character.charCodeAt(0))
  return { file: new File([bytes], 'live.jpg', { type: 'image/jpeg' }), elements: frame.elements }
}

export function pointInImage(x: number, y: number, bounds: Region) {
  const clamp = (number: number) => Math.min(1, Math.max(0, number))
  return {
    x: clamp((x - bounds.x) / bounds.width),
    y: clamp((y - bounds.y) / bounds.height),
  }
}

type Point = Pick<Region, 'x' | 'y'>

export function selectedElement(elements: Region[], point: Point) {
  return elements.find(({
    x,
    y,
    width,
    height,
  }) =>
    x <= point.x && y <= point.y && point.x < x + width && point.y < y + height)
}

export function dragArea(start: Point, end: Point) {
  return {
    x: Math.min(start.x, end.x),
    y: Math.min(start.y, end.y),
    width: Math.abs(start.x - end.x),
    height: Math.abs(start.y - end.y),
  }
}

// Cover every selected pixel, including fractional edges at high zoom.
export function pixels(region: Region, width: number, height: number) {
  const x = Math.floor(region.x * width)
  const y = Math.floor(region.y * height)
  return {
    x,
    y,
    width: Math.min(width, Math.ceil((region.x + region.width) * width)) - x,
    height: Math.min(height, Math.ceil((region.y + region.height) * height)) - y,
  }
}

export function paint(canvas: HTMLCanvasElement, original: ImageBitmap, marks: Mark[], exporting = false) {
  const { width, height } = original
  const crop = marks.findLast(mark => mark.tool === 'Crop')
  const bounds = crop
    ? pixels(crop, width, height)
    : {
        x: 0,
        y: 0,
        width,
        height,
      }
  canvas.width = exporting ? bounds.width : width
  canvas.height = exporting ? bounds.height : height
  const context = canvas.getContext('2d')!
  if (exporting)
    context.translate(-bounds.x, -bounds.y)
  context.drawImage(original, 0, 0)
  for (const mark of marks) {
    const box = pixels(mark, width, height)
    if (mark.tool === 'Redact') {
      context.fillStyle = '#000'
      context.fillRect(box.x, box.y, box.width, box.height)
    }
    else if (mark.tool === 'Highlight') {
      context.strokeStyle = '#ff2525'
      context.lineWidth = Math.max(3, Math.round(Math.max(width, height) / 300))
      context.strokeRect(box.x, box.y, box.width, box.height)
    }
  }

  if (crop && !exporting) {
    context.fillStyle = 'rgba(0,0,0,0.65)'
    context.beginPath()
    context.rect(0, 0, width, height)
    context.rect(bounds.x, bounds.y, bounds.width, bounds.height)
    context.fill('evenodd')
  }
}

export async function flatten(original: ImageBitmap, marks: Mark[], name: string) {
  const canvas = document.createElement('canvas')
  paint(canvas, original, marks, true)
  try {
    const image = await new Promise<Blob | null>(resolve => canvas.toBlob(resolve, 'image/png'))
    if (!image)
      throw new Error('Image export failed.')
    return new File([image], name, { type: 'image/png' })
  }
  finally {
    canvas.width = canvas.height = 0
  }
}
