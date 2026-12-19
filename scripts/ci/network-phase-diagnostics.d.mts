interface NetworkPhaseDiagnostics {
  enter: (phase: string) => void
  cleanup: (phase: string) => void
  event: (event: string) => void
  finish: () => void
}

export function networkPhaseDiagnostics(output?: string): NetworkPhaseDiagnostics

export function closeNetworkFixture(phases: NetworkPhaseDiagnostics, resources: {
  testFailure?: unknown
  browser?: { close: () => Promise<void> }
  fixture: { close: () => Promise<void> }
} & ({
  captureTransport: () => Promise<void>
} | {
  stopClients: () => Promise<void>
  writeReport: () => Promise<void>
})): Promise<void>
