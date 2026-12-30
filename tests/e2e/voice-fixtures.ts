import type { Page } from '@playwright/test'

export async function openDictation(page: Page) {
  await page.getByRole('button', { name: 'Add images or files', exact: true }).click()
  await page.getByRole('menuitem', { name: 'French dictation' }).click()
  return page.getByRole('dialog', { name: 'French dictation' })
}

// Synthetic API boundaries only. No test opens a real microphone.
export async function mockSpeech(page: Page) {
  await page.addInitScript(() => {
    const permission = Object.assign(new EventTarget(), { state: 'granted' })
    Object.defineProperty(navigator, 'permissions', { configurable: true, value: { query: async () => permission } })
    window.addEventListener('revoke-microphone', () => {
      permission.state = 'denied'
      permission.dispatchEvent(new Event('change'))
    })

    class Engine {
      static available = async ({ langs, processLocally }: { langs: string[], processLocally: boolean }) => langs[0] === 'fr-FR' && processLocally ? 'available' : 'unavailable'
      local = false
      lang = ''
      get processLocally() { return this.local }
      set processLocally(local: boolean) { this.local = local }
      onstart = () => {}
      onend = () => {}
      onresult = (_: unknown) => {}
      abort() {}
      start() {
        if (!this.processLocally || this.lang !== 'fr-FR')
          throw new Error('French local recognition required')
        this.onstart()
      }

      stop() {
        document.documentElement.dataset.micClosed = 'true'
        window.addEventListener('deliver-transcript', () => {
          this.onresult({ results: [{ isFinal: true, 0: { transcript: 'carne et a c p' } }] })
          this.onend()
        }, { once: true })
      }
    }

    Object.defineProperty(window, 'SpeechRecognition', { configurable: true, value: Engine })
    Object.defineProperty(navigator, 'mediaDevices', {
      configurable: true,
      value: {
        getUserMedia: async () => {
          const track = {
            stop() {
              document.documentElement.dataset.micClosed = 'true'
            },
          }
          return { getAudioTracks: () => [track], getTracks: () => [track] }
        },
      },
    })

    class Context {
      sampleRate = 16000
      audioWorklet = { addModule: async () => {} }
      async resume() {}
      async close() {}
      createMediaStreamSource() {
        return { connect: () => ({ connect() {} }) }
      }
    }

    class Worklet {
      port = {
        onmessage: (_: unknown) => {},
        postMessage: () => {
          window.addEventListener('deliver-audio', () => {
            this.port.onmessage({ data: new Float32Array([0, 0.5, 0, -0.5]) })
          }, { once: true })
        },
      }
    }

    Object.defineProperty(window, 'AudioContext', { configurable: true, value: Context })
    Object.defineProperty(window, 'AudioWorkletNode', { configurable: true, value: Worklet })
  })
}
