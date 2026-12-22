// The guest extracts each inbox snapshot with tar, then restores read access.
// The file can disappear, contain partial JSON or still have private permissions.
// Keep this function self-contained for probes sent to the guest as source.
export function createInboxReader(read, now = () => performance.now()) {
  let unavailableSince
  return () => {
    try {
      const messages = JSON.parse(read())
      unavailableSince = undefined
      return Array.isArray(messages) ? messages : []
    }
    catch (error) {
      if (error.code !== 'ENOENT' && error.code !== 'EACCES' && !(error instanceof SyntaxError))
        throw error

      // Storage completion can wait indefinitely. Surface persistent errors even
      // when the caller has no local deadline.
      const at = now()
      unavailableSince ??= at
      if (at - unavailableSince >= 5000)
        throw error
      return []
    }
  }
}
