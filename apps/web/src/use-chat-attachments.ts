import type { Ref } from 'vue'
import type { ChatAttachment } from '../../../packages/contracts/chats'
import type { DraftState } from './attachments'
import type { VisualSource } from './visual-context'
import {
  computed,
  onBeforeUnmount,
  provide,
  reactive,
  ref,
} from 'vue'
import { apiUpload } from './api'
import { reuseAttachmentKey } from './attachment-media'
import {
  isImage,
  MAX_ATTACHMENTS,
  MAX_MESSAGE_SIZE,
  validateSelection,
} from './attachments'

export interface ImageExport {
  source: VisualSource
  file: File
}

interface Composer {
  busy: Ref<boolean>
  error: Ref<string>
  canAdd: () => boolean
  chatId: () => string | undefined
  focus: () => void
}

export function useChatAttachments({
  busy,
  error,
  canAdd,
  chatId,
  focus,
}: Composer) {
  const attachments = ref<ChatAttachment[]>([])
  const previews = ref<Record<string, string>>({})
  // Per-item upload state: uploading during send, failed (retried by the next send), or rejected locally.
  const attachmentStates = ref<Record<string, DraftState>>({})
  const files = new Map<string, File>()
  // A failed upload may have reached the server. Redaction is only offered
  // before the first attempt so its promise about the original remains true.
  const attempted = reactive(new Set<string>())
  const editableImages = computed(() => attachments.value.filter(item =>
    item.kind === 'image' && !!previews.value[item.id] && files.has(item.id) && !attempted.has(item.id)))
  const imageSource = (id: string) => files.get(id)
  // The conversation each file was stored in: another one needs its own copy.
  const uploaded = new Map<string, string>()
  const dragging = ref(0)
  // Rejected files must be removed before sending; nothing is sent while a file uploads.
  const attachmentsBlocked = computed(() => Object.values(attachmentStates.value).some(item => item.status === 'rejected' || item.status === 'uploading'))

  function releaseFile(id: string) {
    if (previews.value[id])
      URL.revokeObjectURL(previews.value[id])
    delete previews.value[id]
    delete attachmentStates.value[id]
    files.delete(id)
    attempted.delete(id)
    uploaded.delete(id)
  }

  function removeAttachment(id: string) {
    releaseFile(id)
    attachments.value = attachments.value.filter(attachment => attachment.id !== id)
  }

  function clearAttachments() {
    for (const attachment of attachments.value)
      removeAttachment(attachment.id)
  }

  function addFiles(selected: File[]) {
    // Files only go with a message, which needs access to the agent.
    if (busy.value || !canAdd())
      return
    const selection = validateSelection(attachments.value.map(attachment => ({ size: attachment.size, rejected: attachmentStates.value[attachment.id]?.status === 'rejected' })), selected)
    if (selection.error) {
      error.value = selection.error
      return
    }

    error.value = ''
    for (const [index, file] of selected.entries()) {
      const id = crypto.randomUUID()
      const attachment: ChatAttachment = {
        id,
        name: file.name || 'pasted-image.png',
        size: file.size,
        kind: ['image/png', 'image/jpeg', 'image/webp', 'image/gif'].includes(file.type) ? 'image' : 'file',
        mediaType: file.type,
        chatId: '',
        digest: '',
        createdAt: 0,
      }
      const rejected = selection.rejected[index]
      // A rejected file is shown with its reason but never uploaded.
      if (rejected)
        attachmentStates.value[id] = { status: 'rejected', error: rejected }
      else
        files.set(id, file)
      if (isImage(attachment))
        previews.value[id] = URL.createObjectURL(file)
      attachments.value.push(attachment)
    }
  }

  // Prepare the entire selection before replacing anything. Both comparison
  // images must still be editable and fit together in the current draft.
  function saveImages(images: ImageExport[]) {
    if (busy.value || !canAdd())
      return 'Draft unavailable.'

    const replaced = new Set<string>()
    for (const { source } of images) {
      if (!source.id)
        continue
      if (replaced.has(source.id) || files.get(source.id) !== source.file || !editableImages.value.some(item => item.id === source.id))
        return 'The original image is no longer editable.'
      replaced.add(source.id)
    }

    const remaining = attachments.value.filter(item => !replaced.has(item.id))
    const selection = validateSelection(remaining.map(item => ({
      size: item.size,
      rejected: attachmentStates.value[item.id]?.status === 'rejected',
    })), images.map(image => image.file))
    const problem = selection.error || selection.rejected.find(reason => reason)
    if (problem)
      return problem

    const staged: (ImageExport & { id: string, preview: string })[] = []
    try {
      for (const { source, file } of images) {
        if (source.file !== file) {
          staged.push({
            source,
            file,
            id: crypto.randomUUID(),
            preview: URL.createObjectURL(file),
          })
        }
      }
    }
    catch {
      for (const { preview } of staged)
        URL.revokeObjectURL(preview)
      return 'Could not prepare image previews.'
    }

    const next = [...attachments.value]
    for (const {
      source,
      file,
      id,
      preview,
    } of staged) {
      const position = source.id ? next.findIndex(item => item.id === source.id) : next.length
      if (source.id)
        releaseFile(source.id)
      files.set(id, file)
      previews.value[id] = preview
      next.splice(position, source.id ? 1 : 0, {
        id,
        name: file.name,
        size: file.size,
        kind: 'image',
        mediaType: file.type,
        chatId: '',
        digest: '',
        createdAt: 0,
      })
    }

    attachments.value = next
  }

  // An attachment already sent in this chat goes back into the draft as the same record; it has
  // no local file, so sending does not upload it again.
  function reuseAttachment(attachment: ChatAttachment) {
    if (busy.value || attachment.chatId !== chatId())
      return
    if (!attachments.value.some(item => item.id === attachment.id)) {
      if (attachments.value.length >= MAX_ATTACHMENTS) {
        error.value = `Attach up to ${MAX_ATTACHMENTS} files per message.`
        return
      }

      const total = attachments.value.reduce((sum, item) => sum + (attachmentStates.value[item.id]?.status === 'rejected' ? 0 : item.size), 0)
      if (total + attachment.size > MAX_MESSAGE_SIZE) {
        error.value = 'Attachments must total at most 40 MB per message.'
        return
      }

      error.value = ''
      attachments.value.push({ ...attachment })
    }

    focus()
  }

  provide(reuseAttachmentKey, { chatId, reuse: reuseAttachment })

  function dropFiles(event: DragEvent) {
    dragging.value = 0
    addFiles(Array.from(event.dataTransfer?.files ?? []))
  }

  function pasteFiles(event: ClipboardEvent) {
    const pasted = Array.from(event.clipboardData?.files ?? [])
    if (!pasted.length)
      return
    event.preventDefault()
    addFiles(pasted)
  }

  onBeforeUnmount(clearAttachments)

  function restoreAttachments(returned: ChatAttachment[]) {
    const kept = new Set(attachments.value.map(attachment => attachment.id))
    attachments.value = [...attachments.value, ...returned.filter(attachment => !kept.has(attachment.id))]
  }

  async function uploadAttachments(chatId: string, selectedAttachments: ChatAttachment[], currentComposition: () => boolean) {
    // Items without a local file (reused or already sent records) are never uploaded again.
    const pendingUploads = selectedAttachments.filter(attachment => files.has(attachment.id) && uploaded.get(attachment.id) !== chatId)
    for (const attachment of pendingUploads) {
      attempted.add(attachment.id)
      attachmentStates.value[attachment.id] = { status: 'uploading' }
    }

    const results = await Promise.allSettled(pendingUploads.map(async (attachment) => {
      try {
        const saved = await apiUpload<ChatAttachment>(`/chats/${chatId}/attachments/${attachment.id}?name=${encodeURIComponent(attachment.name)}`, files.get(attachment.id)!, {
          headers: { 'Content-Type': 'application/octet-stream' },
          onProgress: (progress) => {
            if (!currentComposition())
              return
            const current = attachmentStates.value[attachment.id]
            if (current?.status === 'uploading')
              current.progress = progress
          },
        })
        if (!currentComposition())
          return
        Object.assign(attachment, saved)
        uploaded.set(attachment.id, chatId)
        delete attachmentStates.value[attachment.id]
      }
      catch (e) {
        // The item stays in the draft; the next send retries it.
        if (currentComposition() && attachments.value.some(item => item.id === attachment.id))
          attachmentStates.value[attachment.id] = { status: 'failed', error: (e as Error).message || 'Upload failed.' }
        throw e
      }
    }))
    return results.every(result => result.status === 'fulfilled')
  }

  return {
    attachments,
    previews,
    attachmentStates,
    dragging,
    attachmentsBlocked,
    editableImages,
    imageSource,
    saveImages,
    removeAttachment,
    clearAttachments,
    addFiles,
    dropFiles,
    pasteFiles,
    uploadAttachments,
    restoreAttachments,
  }
}
