/* global AudioWorkletProcessor, registerProcessor */
// The audio context resamples mono input to 16 kHz. Return at most 30 seconds
// in a single transfer and leave the output silent.
class Microphone extends AudioWorkletProcessor {
  constructor() {
    super()
    this.samples = new Float32Array(30 * 16000)
    this.length = 0
    this.port.onmessage = () => this.finish()
  }

  finish() {
    if (!this.samples)
      return

    const audio = this.samples.subarray(0, this.length)
    this.port.postMessage(audio, [audio.buffer])
    this.samples = null
  }

  process(inputs) {
    if (!this.samples)
      return false
    const channel = inputs[0][0]
    if (channel) {
      const remaining = this.samples.length - this.length
      this.samples.set(channel.subarray(0, remaining), this.length)
      this.length += Math.min(channel.length, remaining)
      if (this.length === this.samples.length)
        this.finish()
    }

    return !!this.samples
  }
}

registerProcessor('microphone', Microphone)
