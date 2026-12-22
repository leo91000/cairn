> Status: Superseded by [ADR-0083](0083-local-conversation-disks-without-s3.md): disks are no longer transferred to remote storage.

# Direct storage transfers entrusted to nodes

Date: October 28, 2026. Status: accepted by the owner after `grill-with-docs` scoping.

The manager currently concentrates disk contents, their codec, and their transfers to remote storage. We choose direct uploads and reads between execution nodes and storage, with authorization, reference, and publication coordination retained by the manager. The protocol is provider-independent; each driver declares and qualifies its capabilities. This evolution complements ADR-0009, ADR-0010, and ADR-0036 and does not turn synchronization into continuous journal replication.

Each node's Cairn supervisor is a trusted verification authority for the data it publishes. Nodes belong to their own installation; we do not add a second full download by another node to approve every block. Checks for size, content hash, authenticated encryption, and transfer integrity remain mandatory. The manager may receive a receipt of that verification without treating a signature as independent proof of the computation performed. The installation root key is not delegated; the new format permits keys scoped to authorized objects.

Existing data is converted gradually under a bounded budget, with no blocking global migration at startup. Its old read path may remain explicitly until verified conversion; that compatibility is a migration step, never a silent fallback after a failure of the new path. New writes and reads in direct mode report their failures and do not automatically transit through the manager. A provider or node with insufficient capabilities or network access must expose direct mode as unavailable.

The unconfirmed local generation remains durable and protected until publication is acknowledged. An upload delay, even prolonged, is reported without suspending the agent: writes stay local and publications are retried. Loss of the node before publication can lose that work. Integrity and free-space protections remain active; a read requiring an unavailable remote block must wait. This decision replaces the temporary `backup-lag` pause from ADR-0062.

The protocol handles ambiguous PUTs, still-valid authorizations, revocation, and late writes before releasing references or collecting objects. A lost response does not count as success. The manager keeps tombstones and reconciles objects for which a write might still complete; a negative HEAD does not prove a PUT has finished.

A corruption report durably retains the block's identity on the node until explicitly reconciled. Journal acknowledgement is serialized with this queue and refuses collection while a report is pending. The manager keeps the provenance of authorized reads: a former holder may only quarantine the exact incarnation it was previously authorized for, including after revocation or point deletion. This monotonic operation renews no access, provides no key, and does not touch a replacement incarnation. A network partition necessarily delays that knowledge for other nodes.

The feasibility study and sources accompanied the old S3 runtime; they were removed with it. See the decision that supersedes this path: [ADR-0083](0083-local-conversation-disks-without-s3.md).

Trust in supervisors also permits S3 drivers that ignore conditional creation, such as the embedded Garage verified during implementation. The supervisor systematically verifies content, hash, size, and the authorized incarnation before every PUT. A retry may replace the encrypted representation of the same content; it does not change the object's logical identity. The protocol requests a signed conditional creation and uses its extra protection when available, without treating it as proof of content. A reader obtains no write rights. This model is unsuitable for untrusted supervisors.
