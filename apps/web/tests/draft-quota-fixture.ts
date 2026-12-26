import { vi } from 'vitest'

export function simulateFullStorage(storage: Pick<Storage, 'setItem'>) {
  const write = vi.spyOn(storage, 'setItem').mockImplementation(() => {
    throw new DOMException('Storage full', 'QuotaExceededError')
  })

  return () => write.mockRestore()
}
