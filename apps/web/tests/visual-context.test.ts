import { expect, it, vi } from 'vitest'
import {
  dragArea,
  imageOrdinal,
  paint,
  pixels,
  pointInImage,
  selectedElement,
} from '../src/visual-context'

it('uses the same historical pixels across rotation, zoom, panning and reverse drags', () => {
  const end = pointInImage(200, 150, {
    x: 0,
    y: 0,
    width: 400,
    height: 200,
  })
  const rotated = pointInImage(200, 350, {
    x: -200,
    y: 50,
    width: 800,
    height: 400,
  })
  expect(rotated).toEqual(end)
  expect(pointInImage(-40, 1000, {
    x: 0,
    y: 0,
    width: 800,
    height: 400,
  })).toEqual({ x: 0, y: 1 })
  const region = dragArea(end, { x: 0.25, y: 0.25 })
  expect(pixels(region, 801, 401)).toEqual({
    x: 200,
    y: 100,
    width: 201,
    height: 201,
  })
})

it('matches only bounded elements from this frame, in smallest-first order', () => {
  const small = {
    x: 0.3,
    y: 0.3,
    width: 0.2,
    height: 0.2,
  }
  const large = {
    x: 0.2,
    y: 0.2,
    width: 0.4,
    height: 0.4,
  }
  expect(selectedElement([small, large], { x: 0.35, y: 0.35 })).toBe(small)
  expect(selectedElement([small, large], { x: 0.5, y: 0.5 })).toBe(large)
  expect(selectedElement([small, large], { x: 0, y: 1 })).toBeUndefined()
})

it('crops and redacts every fractional edge in natural image coordinates', () => {
  const ctx = {
    fillStyle: '',
    fillRect: vi.fn(),
    translate: vi.fn(),
    drawImage: vi.fn(),
  }
  const output = { getContext: () => ctx } as unknown as HTMLCanvasElement
  const image = { width: 500, height: 200 } as ImageBitmap
  paint(output, image, [
    {
      tool: 'Crop',
      x: 0.1,
      y: 0.1,
      width: 0.4,
      height: 0.4,
    },
    {
      tool: 'Redact',
      x: 0.121,
      y: 0.201,
      width: 0.2,
      height: 0.2,
    },
  ], true)
  expect(output).toMatchObject({ width: 200, height: 80 })
  expect(ctx.translate).toHaveBeenCalledWith(-50, -20)
  expect(ctx.fillRect).toHaveBeenCalledWith(60, 40, 101, 41)
  expect(ctx.fillStyle).toBe('#000')
})

it('numbers compared images after reused images and skips non-image attachments', () => {
  const attachments = [
    { id: 'reused', kind: 'image' },
    { id: 'note', kind: 'file' },
    { id: 'before', kind: 'image' },
    { id: 'after', kind: 'image' },
  ]
  expect(imageOrdinal(attachments, 'before')).toEqual(2)
  expect(imageOrdinal(attachments, 'after')).toEqual(3)
})
