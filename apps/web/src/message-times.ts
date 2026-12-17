interface MessageTime {
  datetime: string
  title: string
  label: string
}

function messageClock() {
  return new Intl.DateTimeFormat(undefined, { hour: '2-digit', minute: '2-digit' })
}

export function messageTimeContext(clock = messageClock()) {
  return JSON.stringify(clock.resolvedOptions())
}

/** One reader's timestamps, retained only while its messages remain in the rendered history. */
export class MessageTimes {
  private context = ''
  private clock = messageClock()
  private previous = new Map<number, MessageTime>()
  private current = new Map<number, MessageTime>()

  beginRender() {
    this.clock = messageClock()
    const context = messageTimeContext(this.clock)
    this.previous = context === this.context ? this.current : new Map()
    this.current = new Map()
    this.context = context
  }

  format(timestamp: number): MessageTime {
    let result = this.current.get(timestamp) ?? this.previous.get(timestamp)
    if (!result) {
      const date = new Date(timestamp)
      result = {
        datetime: date.toISOString(),
        title: date.toLocaleString(),
        label: this.clock.format(date),
      }
    }

    this.current.set(timestamp, result)
    return result
  }
}
