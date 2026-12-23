# Nodes introduced by Beacon, without an address

Date: 2026-10-24. Revises the consequence of [ADR-0028](0028-autonomous-installations-behind-the-official-service.md) stating that additional nodes must reach the manager directly and disks do not transit through the relay.

The one-command installation publishes no port, and its manager has only a private origin (`http://manager:4310`). Yet adding a machine required a direct HTTPS address for the manager with a certificate trusted by the node: a TLS proxy, a VPN, and an edit to `compose.json` that rerunning the installer wiped out. The second machine was the hardest part of getting started.

A node added without an address is **introduced** to its manager by Beacon, just as the UI is connected to the installation ([ADR-0033](0033-direct-connection-with-relay-fallback.md)):

- The install command comes from Beacon (`/install/node.sh`) with the installation ID, backend, and the manager's **node certificate fingerprint**. It installs a **node gateway** (`cairn-node-gateway`, a static binary built with Beacon and verified by SHA-256) that exposes `http://127.0.0.1:4319` on the machine, then runs the manager's usual installer through it. The Firecracker and native runtimes, their enrollment, their updates, and disk reads remain unchanged: they see a loopback origin, already accepted over HTTP.
- **Direct connection.** The gateway sends a complete WebRTC offer, including all candidates (`POST /api/relay/{installation}/nodes/direct`). Beacon forwards it through the installation tunnel (`NodeOffer` frame, protocol 5) and returns the complete answer (`NodeAnswer`). The node and manager then exchange over UDP without Beacon; each local connection becomes a DataChannel.
- **Beacon fallback.** When networks prevent a direct connection (blocked UDP, symmetric NAT on both sides), each local connection becomes a WebSocket to Beacon (`/api/relay/{installation}/nodes/connect`), paired with the one the installation opens for that channel (`NodeChannel`). Beacon copies bytes: TLS between the gateway and the manager.
- **Node certificate.** The manager keeps a persistent ECDSA key (`installation-relay/node-certificate.json`). It terminates DTLS on the direct connection and TLS inside the fallback channel. The gateway compares the presented certificate against the fingerprint from its command: Beacon forwards the offer, answer, and bytes without being able to read the traffic or impersonate the manager.
- The manager serves only node routes (`/internal/nodes/`, `/internal/node-restore/`, `/internal/node-workspace/`), each request carrying the enrollment code, node token, or disk authorization it checks.
- The Firecracker container has its own loopback: the node daemon bridges the gateway's origin there over its Unix socket mounted from the host.

The gateway attempts a direct connection on startup and waits up to 20 seconds before falling back to Beacon. After a disconnect, it retries immediately, then less and less frequently (30 seconds to 10 minutes) if networks block it. After 15 seconds with a direct connection available, the gateway gracefully closes its HTTP connections routed through Beacon: an in-flight response, including a multi-part streamed body, finishes completely before closing. The client reconnects directly for its next request, and disks do not stay on Beacon. A pause in the stream is never enough to treat a response as finished.

Beacon bounds offers (30 per minute per address, 32 pending per installation), channel openings per address per minute, and concurrent channels per installation (256) and per address (64). The manager keeps at most 32 direct node connections. Fallback channels close with the installation tunnel; direct connections no longer depend on it once established.

## What Beacon sees

The offer and the answer: both machines' network addresses and their DTLS fingerprints, as for the UI. The gateway holds no credentials: anyone who knows the installation ID can obtain an answer—and thus the manager's addresses—and reach the node routes, which still require the node's code, token, or authorization. On fallback, the size and timing of encrypted traffic, not its content. Beacon also serves the command and the gateway: a compromised Beacon could modify them, just as it can already modify the UI code. The fingerprint protects traffic against interception, not against that case.

## Rejected options

- **Keeping the direct address mandatory**: it remains available, optional, for a local network or VPN that keeps all traffic off Beacon, even when a direct connection is impossible.
- **Routing everything through Beacon in plaintext** (first version of this decision): Beacon would have read node tokens, transferred agent accounts, and disks, and carried all their throughput.
- **A TURN relay on Beacon**: it would relay the same DTLS, but requires a TURN server and credentials, and the UDP it uses is often what is blocked. The WebSocket fallback passes wherever HTTPS can leave.
- **Routing nodes through the existing tunnel**: its base64 JSON frames, capped at 8 MiB, carry only the `/api/*` API, and a large disk transfer would delay the UI.
- **A dependency-free Python gateway**: the standard library has no WebRTC.
- **A WebRTC client in every node process**: four Rust clients, two Python supervisors, and `curl` use the manager origin. A loopback origin leaves them all unchanged.

## Consequences

- The relay protocol advances to version 5. Older installations or Beacons are refused: since the refactoring campaign (2026-10-25), only the current version is accepted, with an update-required message.
- The Beacon image embeds the gateway (`/usr/local/lib/cairn/cairn-node-gateway`, or `CAIRN_NODE_GATEWAY`). Without it, `/install/node.sh` asks for a direct address.
- The gateway is updated by rerunning the command; it does not auto-update.
- A manager that loses its node certificate (lost data) produces a new fingerprint: its nodes must be reinstalled with a new command.
- Uninstalling a node removes the gateway when no other Cairn runtime remains on the machine.
- Rerunning the node installers refreshes their supervisors without re-enrollment or forced restart.
