import type { Locator } from '@playwright/test'

function luminance([red, green, blue]: readonly number[]) {
  const linear = (channel: number) => {
    const srgb = channel / 255
    return srgb <= 0.04045 ? srgb / 12.92 : ((srgb + 0.055) / 1.055) ** 2.4
  }

  return 0.2126 * linear(red!) + 0.7152 * linear(green!) + 0.0722 * linear(blue!)
}

export function textContrast(foreground: readonly number[], background: readonly number[]) {
  const a = luminance(foreground)
  const b = luminance(background)
  return (Math.max(a, b) + 0.05) / (Math.min(a, b) + 0.05)
}

async function renderedContrast(target: Locator, property: 'color' | 'outlineColor') {
  const { background, foreground } = await target.evaluate((element, property) => {
    const canvas = document.createElement('canvas')
    canvas.width = canvas.height = 1
    const pixel = canvas.getContext('2d')!
    const paint = (color: string) => {
      pixel.fillStyle = color
      pixel.fillRect(0, 0, 1, 1)
    }

    function renderedPixel(text?: string) {
      pixel.clearRect(0, 0, 1, 1)
      pixel.globalCompositeOperation = 'source-over'
      if (text)
        paint(text)

      for (let ancestor: Element | null = element; ancestor; ancestor = ancestor.parentElement) {
        const style = getComputedStyle(ancestor)
        pixel.globalCompositeOperation = 'destination-over'
        paint(style.backgroundColor)

        if (style.opacity !== '1') {
          // Opacity applies to the whole painted group, including its background.
          pixel.globalCompositeOperation = 'destination-in'
          paint(`rgba(0, 0, 0, ${style.opacity})`)
        }
      }

      return Array.from(pixel.getImageData(0, 0, 1, 1).data)
    }

    return { background: renderedPixel(), foreground: renderedPixel(getComputedStyle(element)[property]) }
  }, property)
  return textContrast(foreground, background)
}

export function renderedTextContrast(label: Locator) {
  return renderedContrast(label, 'color')
}

export function renderedOutlineContrast(control: Locator) {
  return renderedContrast(control, 'outlineColor')
}
