import type { Page } from '@playwright/test'

interface SavedHistory {
  cursor: number
  top?: number
  follow?: boolean
  entryCount: number
  hasOlder?: boolean
}

export function historyCache(page: Page, chatId: string, operation: 'read' | 'markRunning' = 'read') {
  return page.evaluate(async ({ chatId, operation }) => {
    const db = await new Promise<IDBDatabase>((resolve, reject) => {
      const open = indexedDB.open('cairn-history-v5')
      open.onsuccess = () => resolve(open.result)
      open.onerror = () => reject(open.error)
    })

    try {
      const tx = db.transaction('entries', operation === 'read' ? 'readonly' : 'readwrite')
      const store = tx.objectStore('entries')
      const read = store.getAll()
      const done = Promise.withResolvers<void>()
      tx.onerror = tx.onabort = () => done.reject(tx.error ?? new Error('History transaction failed'))
      tx.oncomplete = () => done.resolve()
      read.onerror = () => done.reject(read.error)

      let currentCount = 0
      let saved: SavedHistory | undefined
      read.onsuccess = () => {
        try {
          for (const entry of read.result) {
            const value = JSON.parse(entry.text)
            if (entry.key.endsWith(`/chats/${chatId}/stream`) && value.cursor > 0)
              currentCount++
            if (value.state?.execution?.chatId === chatId) {
              saved = {
                cursor: value.cursor,
                top: value.position?.top,
                follow: value.position?.follow,
                entryCount: value.entries.length,
                hasOlder: value.hasOlder,
              }
            }

            if (operation === 'markRunning') {
              // The saved conversation list is not a conversation.
              if (value.state?.execution)
                value.state.execution.status = 'running'
              store.put({ ...entry, text: JSON.stringify(value) })
            }
          }
        }
        catch (error) {
          done.reject(error)
          tx.abort()
        }
      }

      await done.promise
      return { totalCount: read.result.length, currentCount, saved }
    }
    finally {
      db.close()
    }
  }, { chatId, operation })
}

export async function savedHistory(page: Page, id: string) {
  return (await historyCache(page, id)).saved
}
