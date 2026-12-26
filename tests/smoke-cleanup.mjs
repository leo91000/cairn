// Report each step independently. Let an existing test failure propagate
// through finally, and check this result before publishing success.
export async function cleanupSmoke(steps) {
  let cleaned = true
  for (const [label, step] of Object.entries(steps)) {
    try {
      await step()
    }
    catch {
      // Docker errors can include the environment passed to the container.
      console.error(`Smoke cleanup failed: ${label}`)
      cleaned = false
    }
  }

  return cleaned
}
