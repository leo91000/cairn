> Status: Partially superseded by [ADR-0075](0075-plugin-hooks-rules-and-scoped-grants.md) for the member role: a member can only run, manually trigger, continue, steer, answer questions for, and create or edit tasks for agents to which the owner grants them access; pausing, archiving, or stopping a conversation or task remains allowed for everyone, whereas deleting a conversation requires access to its agent; access to the requesting conversation's agent suffices to continue or steer a delegated task or answer its questions, as long as that conversation exists; a member's scheduled tasks on an agent they do not (or no longer) have access to are suspended; their hook rules belong to their membership like their tasks. Cairn now records who wrote each entry in a conversation without making it private.

# Sharing a whole installation, without private conversations

Date: 2026-10-03.

The owner shares an entire installation by inviting other Leo accounts by email. There are only two roles: the owner, who manages nodes, coding-agent accounts, secrets, and sharing, and the member, who runs agents. Every member sees every conversation on the installation. The UI shows one current installation at a time.

The other options were an additional administrator or viewer role, and conversations private to their author. Private conversations would have required an author on every piece of installation data and an access check on every query, whereas no installation data currently has an owner. A member already runs agents with the owner's subscriptions and secrets: sharing expresses a level of trust similar to that granted to nodes.

Hard-to-reverse consequences:

- Installation data remains authorless. Adding private conversations later will require assigning ownership to existing conversations.
- Removing a member revokes their access, but does not hide what they already saw or the conversations they created.

## Addendum: tasks and member removal (2026-10-05, #59)

Conversations remain shared across the whole installation. However, each new
task must record its author's Leo account to identify recurring commitments
made with the owner's coding-agent accounts. Existing tasks without an author
will be treated as belonging to the owner.

Removing or having a member leave must disable the scheduled tasks they
authored before completing the removal. Already-admitted runs may finish;
removal deletes neither the tasks nor their work. Deleting tasks will be
reserved for the owner, including tasks authored by a member.

The other option was to let all scheduled commitments keep running after
removal. It would not allow the owner to stop future consumption of their
subscriptions by removing a member. Task authorship serves solely for this
commitment management; it introduces neither private conversations nor a new
role. Implementing this addendum belongs to the follow-up of #59 after the
public deployment blockers.

## Addendum: commitments and public links (2026-10-07, #59)

A task's author is the verified account at creation and remains unchanged when
another member or the owner edits it. Older tasks without an author, and those
created by an agent with its internal rights, are attributed to the owner.
Authorship does not make any conversation private.

A commitment belongs to a specific membership: removing, having leave, or
deleting a member's account ends their scheduled commitments. The account
remains recorded as author. Re-inviting the same account does not restart its
old commitments. To resume a schedule, an authorized account duplicates the
task and becomes the author of that new task. The old tasks remain visible,
editable, and manually runnable. Only the owner can delete a task, regardless
of its author.

The installation consults the official authority before creating or editing a
task, before a scheduled admission, and before reconnecting its relay. It does
not keep an authoritative member list. Removal also requests an immediate
reconciliation from the online installation. If the installation is offline or
that request fails, the next check precedes any new scheduled admission. A
temporary outage defers new admissions without permanently disabling still-valid
commitments. Runs admitted before removal continue. This prefers delayed
scheduling over future consumption that cannot be revoked during a network
partition.

The owner controls the creation and revocation of public links in the shared
UI, including for members' deliverables and older links. Members can view and
copy an already-published link. Removing a member does not automatically revoke
these links: the owner retains the publication and can revoke it explicitly.
Existing links have no reliable author; deleting them in bulk on removal would
lose legitimate publications. Explicit agent grants, scoped to their execution,
still apply. Already-downloaded copies obviously remain with their recipients.

## Addendum: editing and unavailability (2026-10-08, review #116)

The author remains immutable. Only that author or the owner can edit a task's
content or re-enable it. A member can only pause or archive another author's
task without changing its other fields. This includes older tasks attributed to
the owner. To make a different commitment, the member duplicates the task and
becomes the author of the copy. Reassigning authorship on every edit was
rejected: a simple correction by the owner could otherwise allow a member's
commitment to survive their removal.

Pausing and archiving alone do not require a check with the official authority:
they reduce future work and remain possible during an outage. New scheduled
admissions always wait for a current check, including after their preparation.
Their loop is independent of launching and resuming already-admitted work: an
official-authority wait does not delay them. Refusal of an admission for lack
of authority is recorded on the task; a preparation error specific to one task
is logged and advances its next run time without blocking other tasks.
