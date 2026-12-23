# Direct connection when the network allows it, relay fallback otherwise

Date: 2026-10-06. Revises the first consequence of ADR-0028 (all UI traffic
passes through the relay). The autonomous-installations model, the Leo account
as the sole access method, and the security rules remain unchanged. Plan: #98.

The UI (web and Android) exchanges messages, API calls, and conversation
streams with the installation over a **direct connection** when the network
allows it. The existing official-service relay remains the **fallback**: it is
used on open, when direct fails (symmetric NAT, blocked UDP, firewall), and
during failover. Route selection is automatic, following the direct/relay
principle of Steam's networking without imposing its SDK.

The direct connection uses WebRTC (ICE with STUN, then a DTLS-encrypted
DataChannel). It is the only technique available in a browser that reaches a
machine without an inbound port, domain, or public certificate: the
installation opens only outbound UDP flows, and each peer's self-signed DTLS
certificate is pinned by its fingerprint, delivered through the authenticated
signaling channel. Direct HTTPS or WebSocket connections to the installation
were again rejected for the reasons in ADR-0028 (domain, certificate, inbound
port).

## Separation of roles

- **Signaling and authorization**: always the official service. It verifies
  the session, role, and installation, then issues a signed direct-connection
  grant and relays the offer, answer, and ICE candidates over the
  installation's already-authenticated tunnel.
- **Content transport**: the direct DataChannel, or the relay as fallback. Both
  carry the same application-protocol frames (requests, responses,
  credit-based streams, cancellation); the installation handles them with the
  same dispatcher, and only the source of the identity changes.

## Authorizing a direct connection

The installation accepts a DataChannel only with a grant signed by the
official service, verified with a public key received over its authenticated
tunnel. The grant identifies the installation, the Leo account, the role, the
session, the access generation, the client's DTLS fingerprint, and an expiry
of a few minutes. The installation compares the peer's fingerprint after the
DTLS handshake: a stolen grant is useless to any other client.

The client renews the grant before it expires through the official service,
which re-verifies the session and role. The official service immediately
notifies the installation, over the tunnel, of any sign-out, session
expiration or revocation, member removal, role change, detach, rotation, or
permanent revocation; the installation closes the affected channels. If the
tunnel is down, no new direct connection is possible and existing ones close
when their grant expires: the official service remains the authority. There is
no anonymous local access and no local password.

## What stays on the official service

- Accounts, logins, sessions, claims, sharing, auditing, availability, and the
  approved version of installations; signaling itself.
- External MCP clients: they require a public HTTPS URL with OAuth and do not
  speak WebRTC.
- Public deliverable links: anonymous recipients, stable URL, security headers
  enforced by the official service.
- Push notifications: Web Push and Android keys are held by the official
  service, which must reach a device whose app is closed.
- The fallback relay.

## What the official service sees

- Direct connection: only signaling metadata (account, installation,
  timestamps, DTLS fingerprints, and ICE candidates, hence IP addresses),
  never the content.
- Fallback relay: content in memory, in transit, without storing it, as today.
- In all cases, the official service serves the web UI code: the direct
  connection protects content from central-service copies and logs, not from a
  compromised official service. It is not end-to-end encryption against it.

Storage does not change: conversations, projects, files, secrets, and disks
stay on the installation, its nodes, and their S3. The device is not the sole
copy of history.

## Options rejected or deferred

- TURN relay: it would preserve end-to-end DTLS encryption on fallback, but
  requires operating TURN servers. The existing application relay already
  covers networks restricted to HTTPS 443; TURN is deferred and could be added
  as an intermediate route without changing this model.
- Steam SDK: unusable in a browser.
- Binary resources (images, attachments, downloads): they remain on the relay
  in the initial delivery, because a DataChannel does not directly serve a
  resource URL. Messages, API calls, and streams go direct.

## Consequences

- The relay protocol gains signaling, renewal, and revocation frames for
  direct connections. Since the refactoring campaign (2026-10-25), only the
  current version is accepted; any other version requires an update.
- An in-flight request during failover is replayed only if it is idempotent
  (read, stream resumed with its cursor) or carries a client identifier
  (sending a message: an already-used identifier counts as success). Other
  requests fail visibly, like a relay disconnect today.
- The installation must be able to send outbound UDP for direct; otherwise
  everything goes through the relay. A setting allows disabling direct.
- The [single official process decision](0032-single-official-relay-process.md)
  remains necessary for signaling and immediate revocation notification.
- On the DataChannel, frames are fragmented into messages of at most 16 KiB,
  for interoperability and so that a large message does not block other
  requests on the ordered channel.
