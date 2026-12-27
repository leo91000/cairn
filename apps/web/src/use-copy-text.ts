import { onBeforeUnmount, ref } from 'vue'
import { notify } from './api'
import { writeClipboard } from './clipboard'

export async function copyText(text: string) {
  try {
    await writeClipboard(text)
    return true
  }
  catch {
    notify('Clipboard unavailable. Select the text to copy it.')
    return false
  }
}

export function useCopyText(text: () => string) {
  const copied = ref(false)
  let timer: ReturnType<typeof setTimeout>

  async function copy() {
    if (!await copyText(text()))
      return
    copied.value = true
    clearTimeout(timer)
    timer = setTimeout(() => copied.value = false, 2000)
  }

  onBeforeUnmount(() => clearTimeout(timer))
  return { copy, copied }
}
