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

The budget follows the free space: a quarter of what the cache could occupy, up to
18 GiB. Below 9 GiB of room it is held at 2.25 GiB, unless that exceeds half the
room. The manager first sets aside the free-space reserve of the storage policy.

Eviction follows use. Superseded archives go first, then the least recently used
projects. One ninth of the budget is reserved for archives of at most 128 MiB.

Only a start may evict a current archive. Background work replaces superseded ones
and otherwise leaves projects out, most recently used first. This is what prevents
rebuild and download loops, whatever the budget.

A start may always use 2.25 GiB, so a full disk makes it no worse than before. The
cache in turn yields to work that lacks space: down to that floor when a start waits,
and entirely if that is not enough. Down to the floor it yields without knowing the
need, so a start that also waits for other runs can cost an archive in vain. Below the
floor it yields only what covers the need. An installed node keeps its native pool on another filesystem, where evicting archives frees the node's disk
budget but no pool space.

The last use is stored as file times beside the archives, and a node also records the
manager's last catalogue there. Both affect only the order of eviction, so they need no
migration, no durability and no recovery. On a node, only a newer archive of the same
project makes one obsolete. Its absence from the catalogue does not, because rebuilding
an archive or pausing the node also causes it.

## Consequences

- Projects alternating on a manager or a node keep their archives while the disk has
  room for them. On a disk too small for all of them, the least recent ones are
  rebuilt when they start.
- The cache can occupy more disk than before. It counts as reclaimable space and is
  trimmed when free space shrinks. Trimming starts at one and a half times the budget
  so that eviction and refilling do not alternate. Up to there a project may still
  replace its own archive.
- The limit of 2 GiB per archive, and per set of projects in a run, is unchanged. A
  project that outgrows it is not cached at all. That limit also bounds placement and
  transfers, so raising it is a separate decision.
- A manager and nodes of different versions keep working together. Without a last use
  in the catalogue, a node orders archives by its own uses. A node announces that it
  sizes its own cache; the manager offers others only what fits their fixed 2 GiB.

## Alternatives rejected

- **A higher fixed limit.** It fails for the next large project and on small disks.
- **A fixed quota per project.** It reserves space for idle projects and still needs
  a rule for when the quotas do not fit.
- **Letting background work evict the least recently used archive.** Two current
  archives that do not fit together would replace each other every minute.
