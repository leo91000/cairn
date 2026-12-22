# Single official relay process before distributed coordination

Date: 2026-10-06. Addendum to ADR-0028 and explicit restriction of spec #43
("multiple processes possible") for the initial delivery of #59.

The supported deployment uses a single official process for account and access
mutations, installation requests, and relay WebSockets. Connections and their
revocation notifications live inside this process. This restriction allows
immediately cutting the affected streams on sign-out, removal, detach,
rotation, or permanent revocation of an installation. Persisted verification
does not replace this local guarantee.

Replicas with per-installation affinity were rejected: a sign-out on one
process would not notify that session's streams on the others. Distributed
coordination would require shared connection routing and revocation
notifications with recovery of missed notifications. That implementation is
deferred; adding replicas requires revising this decision and testing
cross-process revocations, including after reconnection.

For mutations made outside this process (for example, an operator deletion in
the database), an established tunnel verifies its identity every 30 seconds,
with a five-second timeout per check. A confirmed revocation closes the
tunnel; a temporary error closes it only after three consecutive failures,
resetting on success. Closing can therefore take about 95 seconds after the
last successful check if every request times out. This trade-off reduces
Postgres reads per tunnel and prevents a brief outage from disconnecting every
installation. Opening a tunnel remains rejected on error. Session expirations
and stream cancellations are handled independently of database waits. Runs
already admitted on the installation continue during a relay outage.
