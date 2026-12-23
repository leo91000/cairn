# Bounded warm-up and reclamation of runtime images

Date: 2026-10-05.

## Finding

A CLI-update image may inherit a populated Codex home. Anonymous warm-up
rejects it and retries every ten seconds. Local runtime images, and their
announcements on the manager side, are never reclaimed.

## Decision

A CLI-update image clears the Codex home after update operations. Only a fresh,
anonymous VM may replace that inherited home before receiving the accountless
schemas. An already-initialized VM remains rejected.

Warm-up failures wait 10, 20, 40, 80, then 160 seconds; the sixth failure opens
the circuit for one hour. The exponential backoff is capped at 160 seconds. A
success resets the counter to zero; a new runtime loaded by a new controller
starts without failure history. Cancellations do not count as failures. A guest
from another version is rejected.

At startup and every ten minutes, the controller reclaims images that are
neither current nor referenced by a disk, environment, or template. Reference
publication (including during remote restores) and reclamation are serialized;
an unreadable reference aborts the entire cycle. Images are counted within the
allocated disk budget.

## Consequences

A broken warm-up stops producing continuous writes while remaining retryable.
A resume keeps its data and uses the current version's components. Downloading
and running older runtimes is no longer supported.
