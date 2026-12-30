import type { Capture } from './dictation'
import microphoneUrl from './microphone.js?url&no-inline'

export async function recordForNode({ signal, listening }: Capture) {
  const context = new AudioContext({ sampleRate: 16000 })
  let stream: MediaStream | undefined
  const stopTracks = () => {
    stream?.getTracks().forEach(track => track.stop())
    stream = undefined
  }

  const close = () => {
    stopTracks()
    if (context.state !== 'closed')
      void context.close()
  }

  signal.addEventListener('abort', close, { once: true })
  try {
    await context.resume()
    if (context.sampleRate !== 16000)
      throw new Error('16 kHz audio unavailable')
    await context.audioWorklet.addModule(microphoneUrl)
    signal.throwIfAborted()
    stream = await navigator.mediaDevices.getUserMedia({ audio: { channelCount: 1 } })
    signal.throwIfAborted()
    const track = stream.getAudioTracks()[0]
    const node = new AudioWorkletNode(context, 'microphone', { channelCount: 1, channelCountMode: 'explicit' })
    return await new Promise<Float32Array>((resolve, reject) => {
      signal.addEventListener('abort', () => reject(signal.reason), { once: true })
      const failed = () => reject(new Error('Recording interrupted'))
      track.onended = failed
      node.onprocessorerror = failed
      node.port.onmessage = event => resolve(event.data)
      context.createMediaStreamSource(stream!).connect(node).connect(context.destination)
      listening(() => {
        // Release the microphone even if the worklet is suspended. Keep the
        // context open just long enough to return the buffered samples.
        stopTracks()
        node.port.postMessage('stop')
      })
    })
  }
  finally {
    signal.removeEventListener('abort', close)
    close()
  }
}
