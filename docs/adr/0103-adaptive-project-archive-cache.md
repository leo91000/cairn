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

The budget is a quarter of the space that the cache could occupy, at most 18 GiB, and
at least 2.25 GiB unless that exceeds half of this space. The manager first sets aside
the free-space reserve of the storage policy.

A node must also respect its storage budget. The manager expires idle environments, with
their unpushed changes, when less than a configured target is left of it, 64 GiB by
default. A larger cache must not be what brings a node below that. There, archives beyond
2.25 GiB may take a quarter of what is left beyond the target, or beyond 64 GiB if that
is more, and the smaller of both results applies. The manager sends the target with each
heartbeat reply, and a node's controller checks the cache before it publishes each
measurement of its disk. It counts the growth that this measurement requests as granted,
because the manager reserves it at once. If the archives no longer fit, the node removes
them and measures again. While other work prevents that, the measurement does not
authorize any expiration.

The target does not concern a disk without the native pool, which includes the manager's.
No environment expires because such a disk is full.

Eviction follows use. Superseded archives go first, then the least recently used
projects. One ninth of the budget is reserved for archives of at most 128 MiB.

Of all builds and downloads, only those of a start may evict a current archive.
Background ones only replace superseded archives, and otherwise leave the least recently
used projects out. This is what prevents rebuild and download loops, whatever the budget.

A start may always use 2.25 GiB, so a full disk makes it no worse than before. The
cache in turn yields to work that lacks space. While the manager keeps a start waiting
for a node, that node's cache goes down to the floor. It does so without knowing the
need, so a start that also waits for other runs can cost an archive in vain. Once a
start is on the node, its preparation can also take the archives below the floor. Its
admission only does so if they cover what it lacks. An installed node keeps its native pool on another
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
- The cache can occupy more disk than before, but beyond the floor only while more than
  the free-space target is left of a node's budget. Trimming starts at one and a half
  times the budget, or at that target, so that eviction and refilling do not alternate.
  Up to there a project may still replace its own archive.
- The reservations of active work count as used, so a busy node can trim archives that
  would fit once that work ends. Preloads fetch them again after ten minutes at the
  earliest, a start whenever it needs one.
- On a node with less than about 73 GiB left in its storage budget, or a disk with less
  than about 9 GiB of room, the cache stays at 2.25 GiB. Two projects like those above fit
  there. Several large ones still take turns.
- A single start that needs more than the target can still find idle environments
  expired although archives beyond 2.25 GiB hold part of what it lacks. The manager does
  not know their size, and the node only gives them up once the start waits. The fixed
  2 GiB had the same effect. Closing this gap would make every expiration wait for
  another measurement, which belongs to admission.
- A raised target applies to environments at once, and to a node's archives from the next
  heartbeat reply. An environment can expire in between although removing archives would
  have been enough. This only follows a change of the setting, and lasts a few seconds.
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
