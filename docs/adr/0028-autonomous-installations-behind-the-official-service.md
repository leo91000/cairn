> Status: Superseded by [ADR-0069](0069-nodes-introduced-by-beacon.md) for requiring a direct node address: Beacon can introduce nodes to their manager while preserving end-to-end encryption. Autonomous installations remain applicable. [ADR-0083](0083-local-conversation-disks-without-s3.md) removes both the built-in local S3 storage and external S3.

# Autonomous installations, reachable only through the official service

Date: 2026-10-03.

Leo becomes a hosted official service (web interface, Android app, API, and Leo accounts) to which each person attaches their own installations. An installation remains an autonomous unit deployed by a single `curl` command: it keeps conversations, projects, coding-agent accounts, secrets, and disks. The official service keeps only Leo accounts, attachments, members, and roles; it brings all of an account's installations together in a single interface.

The other option was a central platform where the official service would become everyone's manager, with users contributing only execution nodes. That would have made the official service responsible for every user's ChatGPT and Claude subscriptions, GitHub and 1Password tokens, and S3 storage, and would have contradicted the trust model for nodes, which belong to their manager's owner. Direct browser connections to each installation were also rejected: they require a domain, a certificate, and an inbound port, incompatible with a one-command install.

Hard-to-reverse consequences:

- Revised by [ADR-0033](0033-direct-connection-with-relay-fallback.md): the interface switches to a direct connection when the network allows it, with this relay remaining the fallback. The installation itself opens an outbound connection to the official service, which relays the API and UI streams. No inbound port or public URL is required. The relay sees conversation content pass through without storing it; there is no end-to-end encryption, since the official service already serves the UI code.
- A Leo account is the only way to access an installation. The local admin password and `SETUP_TOKEN` go away; an official-service outage makes installations unreachable from the UI without interrupting running executions.
- The official service is authoritative for the owner, members, and their roles. The installation accepts requests from its authenticated tunnel with the identity and role reported by the relay, and does not maintain its own list.
- Claiming uses a pre-filled command with a one-time code, or as a fallback `leo claim`, which prints a code to approve in the app. An unclaimed installation is inaccessible to everyone. Existing installations are not migrated: they are claimed or reinstalled.
- External MCP clients, public deliverable links, and push notifications go through the official service. A public link works only while its installation is online.
- An installation created via `curl` runs on a single machine with built-in local S3 storage, preserving ADR-0009; external S3 can replace it. Additional execution nodes must reach the manager directly (local network, VPN, or optional public URL): disks do not transit through the relay. Revised by [ADR-0069](0069-nodes-introduced-by-beacon.md): without an address, Beacon introduces the node to its manager; they connect directly when the networks allow it, and otherwise through Beacon over TLS that Beacon cannot read. The direct address remains optional.
- The official service sets the approved version for installations, which auto-update using the node drain-and-rollback mechanism. The relay rejects an installation whose protocol is incompatible and the UI shows it as needing an update; the UI supports only one API version, within one version during a deployment.
- If the owner deletes their Leo account or detaches the installation, it becomes unclaimed and inaccessible again, with its data preserved; members lose access. Ownership transfer is not planned.
- The official service lives in this repository as a separate binary with its own Postgres database, and shares the relay protocol types with the installation. Installations keep SQLite.

- Approval is the response from the configured official HTTPS origin, with no redirects, specifying an immutable image verified by Docker digest. It carries no separate signature or anti-rollback counter; the operator can re-approve an earlier compatible image to roll back. Host supervisors are refreshed by rerunning the official install command.
