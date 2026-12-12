/** A pointer or focus resting on a Fil row this long reads its conversation ahead. */
export const AHEAD_DELAY = 150

export interface ReadAheadRow {
  key: string
  /** The conversation's stream path, and its id, or nothing for a row that opens no conversation. */
  path?: string
  chatId?: string
}

export interface ReadAheadActions {
  /** Reads the saved copy from storage, so the conversation shows with the click. */
  warm: (path: string) => void
  /** Reads the conversation's opening from the server. */
  ahead: (path: string, chatId: string) => void
  /** The row's conversation is already open. */
  opened: (key: string) => boolean
}

type Input = 'pointer' | 'focus'

/**
 * When the Fil reads a conversation ahead. A conversation about to open is read from storage
 * at once. A pointer or focus resting on its row for a moment also reads its opening from the
 * server; one sweeping across the Fil, or keys moving through it, read nothing ahead. A press
 * opens the conversation itself: its row reads nothing ahead until another row is entered or
 * the row loses focus, whatever order the touch events of the tap arrive in.
 */
export function filReadAhead(actions: ReadAheadActions) {
  let warmTimer: ReturnType<typeof setTimeout> | undefined
  let pressed: string | undefined
  // The row each input rests on, and the read ahead waiting for its pause.
  const resting: Record<Input, { key: string, timer: ReturnType<typeof setTimeout> } | undefined> = {
    pointer: undefined,
    focus: undefined,
  }

  function stop(input: Input) {
    clearTimeout(resting[input]?.timer)
    resting[input] = undefined
  }

  function warm(row: ReadAheadRow, delay: number) {
    clearTimeout(warmTimer)
    const path = row.path
    if (path)
      warmTimer = setTimeout(() => actions.warm(path), delay)
  }

  function rest(row: ReadAheadRow, input: Input) {
    stop(input)
    const { path, chatId } = row
    if (!path || !chatId || pressed === row.key)
      return
    resting[input] = {
      key: row.key,
      timer: setTimeout(() => {
        resting[input] = undefined
        // The other input resting on the same row has nothing left to read.
        const other = input === 'pointer' ? 'focus' : 'pointer'
        if (resting[other]?.key === row.key)
          stop(other)
        if (pressed !== row.key && !actions.opened(row.key))
          actions.ahead(path, chatId)
      }, AHEAD_DELAY),
    }
  }

  return {
    enter(row: ReadAheadRow) {
      // The pressed row is opening and was read from storage already.
      if (pressed === row.key)
        return
      pressed = undefined
      warm(row, AHEAD_DELAY)
      rest(row, 'pointer')
    },
    leave(row: ReadAheadRow) {
      if (resting.pointer?.key === row.key) {
        clearTimeout(warmTimer)
        stop('pointer')
      }
    },
    focus(row: ReadAheadRow) {
      warm(row, 0)
      rest(row, 'focus')
    },
    blur(row: ReadAheadRow) {
      if (resting.focus?.key === row.key)
        stop('focus')
      // Focus leaving the pressed row ends its press, as entering another row does.
      if (pressed === row.key)
        pressed = undefined
    },
    press(row: ReadAheadRow) {
      pressed = row.key
      stop('pointer')
      stop('focus')
      warm(row, 0)
    },
    dispose() {
      clearTimeout(warmTimer)
      stop('pointer')
      stop('focus')
      pressed = undefined
    },
  }
}
