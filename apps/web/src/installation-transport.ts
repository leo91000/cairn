import { documentSignal } from './document-lifetime'
import { observeTransport } from './transport-observation'

export type TransportRoute = 'direct' | 'relay'

export class ProtocolMismatch extends Error {
  constructor(message = 'Update required: update Cairn before connecting.') {
    super(message)
    this.name = 'ProtocolMismatch'
  }
}

interface Context {
  installationId: string
  csrf: string
  authenticated: boolean
  ready: boolean
  transportRoute: TransportRoute
  protocolError: string
}

export class InstallationTransport {
  constructor(private readonly context: Context, _sessionEnded?: () => void) {}

  availabilityChanged(_online?: boolean) {}

  start() {
    this.context.transportRoute = 'relay'
  }

  stop() {
    this.context.transportRoute = 'relay'
  }

  async request(path: string, url: string, options: RequestInit = {}) {
    if (this.context.protocolError)
      throw new ProtocolMismatch(this.context.protocolError)
    const signal = documentSignal(options.signal)
    const response = await fetch(url, { ...options, signal })
    signal.throwIfAborted()
    if (response.ok) {
      const route = response.headers.get('x-cairn-transport')
      if (route === 'direct' || route === 'relay')
        observeTransport(route, path, options.method || 'GET')
    }

    return response
  }

  source(_path: string, url: string): EventSource {
    const signal = documentSignal()
    if (this.context.protocolError)
      throw new ProtocolMismatch(this.context.protocolError)
    const source = Object.assign(new EventSource(url), { transportRoute: 'relay' as const })
    const close = source.close.bind(source)
    source.close = () => {
      signal.removeEventListener('abort', source.close)
      close()
    }

    signal.addEventListener('abort', source.close, { once: true })
    return source
  }
}
