// Grok and Kiro from Lobe Icons (MIT, docs/LOBE-ICONS-LICENSE.txt). Mistral from Simple Icons (CC0).
export const grokBuild = 'grok-1.0.122'
export const engines = [
  {
    id: grokBuild,
    label: 'Grok Build',
    subscription: 'Grok subscription',
    path: 'M9.27 15.29l7.978-5.897c.391-.29.95-.177 1.137.272.98 2.369.542 5.215-1.41 7.169-1.951 1.954-4.667 2.382-7.149 1.406l-2.711 1.257c3.889 2.661 8.611 2.003 11.562-.953 2.341-2.344 3.066-5.539 2.388-8.42l.006.007c-.983-4.232.242-5.924 2.75-9.383.06-.082.12-.164.179-.248l-3.301 3.305v-.01L9.267 15.292M7.623 16.723c-2.792-2.67-2.31-6.801.071-9.184 1.761-1.763 4.647-2.483 7.166-1.425l2.705-1.25a7.808 7.808 0 0 0 -1.829-1A8.975 8.975 0 0 0 5.984 5.83c-2.533 2.536-3.33 6.436-1.962 9.764 1.022 2.487-.653 4.246-2.34 6.022-.599.63-1.199 1.259-1.682 1.925l7.62-6.815',
  },
  {
    id: 'vibe-3.2.9',
    label: 'Mistral Vibe',
    subscription: 'Mistral API key',
    path: 'M17.143 3.429v3.428h-3.429v3.429h-3.428V6.857H6.857V3.43H3.43v13.714H0v3.428h10.286v-3.428H6.857v-3.429h3.429v3.429h3.429v-3.429h3.428v3.429h-3.428v3.428H24v-3.428h-3.43V3.429z',
  },
  {
    id: 'qualification-only-kiro-3.14.0',
    label: 'AWS Kiro',
    subscription: 'Coming soon',
    path: 'M4.594 6.677C6.67-2.226 18.746-2.211 21.16 6.632c.353 1.297 1.725 7.582-1.673 13.747-1.545 2.797-5.841 5.49-6.99 1.883C8.6 25.477 3.315 24.1 5.789 18.609l-.318.143c-3.57 1.305-3.863-1.208-3.173-2.513.45-.84.727-1.335.937-1.897.353-.975.458-1.568.593-2.498.27-1.837.277-3.607.765-5.167zm8.37.01a.92.92 0 0 0 -.81.428c-.217.323-.33.825-.33 1.462 0 .705.15 1.89 1.14 1.89h.008c.757 0 1.214-.705 1.214-1.89 0-.622-.127-1.125-.367-1.455a1.014 1.014 0 0 0 -.855-.435zm4.08 0a.92.92 0 0 0 -.81.428c-.217.323-.33.825-.33 1.462 0 .705.15 1.89 1.14 1.89h.008c.757 0 1.215-.705 1.215-1.89 0-.622-.128-1.125-.368-1.455a1.014 1.014 0 0 0 -.855-.435z',
  },
]
export type Engine = typeof engines[number]
export function engineFor(id?: string | null) {
  return engines.find(item => item.id === id)
}

export function modelEngine(provider: string, description?: string) {
  if (provider !== 'acp')
    return
  if (description?.startsWith('xAI Grok Build · '))
    return engineFor(grokBuild)
  if (description?.startsWith('Mistral Vibe · '))
    return engineFor('vibe-3.2.9')
}
