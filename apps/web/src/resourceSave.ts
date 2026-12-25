import { ref } from 'vue'
import { ApiError } from './api'

interface ResourceSave<T extends { id: string }, Creation> {
  /** The request creating the resource under this identity. Read once, then replayed as it was. */
  creation: (creationId: string) => Creation
  create: (creation: Creation) => Promise<T>
  /** Sends the current form to the saved resource. */
  update: (id: string) => Promise<T>
  onCreated?: (saved: T) => void
}

// Each editor session owns one creation identity. An uncertain response is replayed
// with its original payload before applying any edits made since that attempt.
export function useResourceSave(initialId: string | null = null) {
  const savedId = ref(initialId)
  const pendingCreation = ref(false)
  let creationId = crypto.randomUUID()
  let attemptedCreation = false
  let uncertainCreation = false
  // Serialized, so that later edits to the form cannot reach the submitted creation.
  let pending: string | undefined

  function reset(id: string | null = null) {
    savedId.value = id
    creationId = crypto.randomUUID()
    attemptedCreation = false
    uncertainCreation = false
    pending = undefined
    pendingCreation.value = false
  }

  // An editor that confirmed the identity is absent can submit a corrected
  // creation. A second lost reply must recover from that exact submission.
  function replacePendingCreation(creation: { creationId?: string | null }) {
    if (!pending || creation.creationId !== creationId)
      throw new Error('No matching creation is pending.')
    pending = JSON.stringify(creation)
  }

  async function save<T extends { id: string }, Creation>({
    creation,
    create,
    update,
    onCreated,
  }: ResourceSave<T, Creation>): Promise<T> {
    if (savedId.value)
      return update(savedId.value)

    // A rejected retry may clear its payload after an earlier attempt committed.
    // Any later acquired ID must receive the latest editable form.
    const replaying = attemptedCreation
    attemptedCreation = true
    pending ??= JSON.stringify(creation(creationId))
    pendingCreation.value = true

    let saved: T
    try {
      saved = await create(JSON.parse(pending))
      if (typeof saved?.id !== 'string' || !saved.id)
        throw new Error('The save response did not include the resource identity.')
    }
    catch (error) {
      // Business validation is a known rejection; let the user correct the form.
      // Network, malformed response and server errors may follow a committed POST.
      if (error instanceof ApiError && error.status >= 400 && error.status < 500 && error.status !== 408) {
        pending = undefined
        pendingCreation.value = uncertainCreation
      }
      else {
        uncertainCreation = true
      }

      throw error
    }

    savedId.value = saved.id
    pending = undefined
    pendingCreation.value = false
    uncertainCreation = false
    onCreated?.(saved)

    return replaying ? update(saved.id) : saved
  }

  return {
    savedId,
    pendingCreation,
    replacePendingCreation,
    reset,
    save,
  }
}
