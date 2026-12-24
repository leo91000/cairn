# ADR-0103: Size the project archive cache from free disk, and evict by use

- Status: accepted
- Date: 2026-12-24

## Context

The manager and each node kept at most 2 GiB of project ZIPs. A single archive may
also reach 2 GiB, so one large project could fill the cache alone. In production,
one project of 2,109,337,218 bytes and one of 88,175,980 bytes exceeded the limit
together by 50 MB. Starting one evicted the other. Its next start cloned and packed
the project again, and background maintenance could not repair this, because it
rightly refused to evict the current archive that had taken the space.

Two rules made it worse. Archives were evicted by build time, so using one did not
protect it. A node preload could also evict an archive that was still current, only
to download it again later.

A larger constant would only move the threshold, and would be wrong on small disks.

## Decision

The budget is 2.25 GiB, unless that exceeds half of what the cache could occupy. It
grows only out of space that would otherwise stay unused: by a quarter of what is free
beyond 64 GiB, or beyond the configured free-space target if that is larger, up to
18 GiB. The manager first sets aside the free-space reserve of the storage policy.

The target matters because the manager expires idle environments, with their unpushed
changes, when a node has less than that free. A disposable cache must never cause it.
The manager therefore sends the target with each heartbeat reply, and a node's
controller checks the cache before it publishes each measurement of its disk. If the
archives no longer fit, it removes them and measures again. While other work prevents
that, the measurement does not authorize any expiration.

Eviction follows use. Superseded archives go first, then the least recently used
projects. One ninth of the budget is reserved for archives of at most 128 MiB.

Only a start may evict a current archive. Background work replaces superseded ones
and otherwise leaves the least recently used projects out. This is what prevents
rebuild and download loops, whatever the budget.

A start may always use 2.25 GiB, so a full disk makes it no worse than before. The
cache in turn yields to work that lacks space. While the manager keeps a start waiting
for a node, that node's cache goes down to the floor. It does so without knowing the
need, so a start that also waits for other runs can cost an archive in vain. Once a
start is on the node, its preparation can also take the archives below the floor, but
only if they cover what it lacks. An installed node keeps its native pool on another
filesystem, where evicting archives frees the node's disk budget but no pool space.

The last use is stored as file times beside the archives, and a node also records the
manager's last catalogue there. Both affect only the order of eviction, so they need no
migration, no durability and no recovery. On a node, only a newer archive of the same
project makes one obsolete. Its absence from the catalogue does not, because rebuilding
an archive or pausing the node also causes it.

## Consequences

- Projects alternating on a manager or a node keep their archives while the disk has
  room for them. On a disk too small for all of them, the least recent ones are
  rebuilt when they start.
- The cache can occupy more disk than before, but beyond the floor only while more
  than the free-space target is unused. Trimming starts at one and a half times the
  budget, or at that target, so that eviction and refilling do not alternate. Up to
  there a project may still replace its own archive.
- The reservations of active work count as used, so a busy node can trim archives that
  would fit once that work ends. Preloads fetch them again after ten minutes at the
  earliest, a start whenever it needs one.
- On a disk with less than about 73 GiB of room, the cache stays at its floor. Two
  projects like those above fit there. Several large ones still take turns.
- The archives within the floor count as used space for admission, as the fixed 2 GiB
  did.
- The limit of 2 GiB per archive, and per set of projects in a run, is unchanged. A
  project that outgrows it is not cached at all. That limit also bounds placement and
  transfers, so raising it is a separate decision.
- A manager and nodes of different versions keep working together. Without a last use
  in the catalogue, a node orders archives by its own uses. A node announces that it
  sizes its own cache; the manager offers others only what fits their fixed 2 GiB.

## Alternatives rejected

- **A higher fixed limit.** It fails for the next large project and on small disks.
- **Reporting archives as free space to the manager.** Admission and disk growth would
  then promise space that is still occupied, and running work could fill the pool first.
- **A fixed quota per project.** It reserves space for idle projects and still needs
  a rule for when the quotas do not fit.
- **Letting background work evict the least recently used archive.** Two current
  archives that do not fit together would replace each other every minute.
