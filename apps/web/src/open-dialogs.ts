/** The dialogs on screen, shared by every one of them, the topmost last. */
const opened: HTMLDialogElement[] = []

export function dialogOpened(dialog: HTMLDialogElement) {
  dialogClosed(dialog)
  opened.push(dialog)
}

export function dialogClosed(dialog: HTMLDialogElement) {
  const index = opened.indexOf(dialog)
  if (index >= 0)
    opened.splice(index, 1)
}

export function dialogsAbove(dialog: HTMLDialogElement) {
  return opened.slice(opened.indexOf(dialog) + 1)
}
