> Status: Superseded by [ADR-0008](0008-current-disk-publication-without-archives.md) for archiving; shared deliverables remain applicable.

# Preserve resume and shared deliverables during archiving

Archiving conversations aims to free primary storage while allowing work to resume: it therefore retains the agent session and working environment, in addition to the history and files. This choice increases the archived volume compared to a simple message export; if an old native session becomes incompatible, a new session will only be offered while keeping the history and files and asking the user for consent.

Deliverables with a public link must remain immediately accessible even when the conversation moves to cold storage: their availability therefore cannot depend on restoring the archive. This exception reduces possible storage savings, but prevents automatic archiving from making shared links unavailable for several hours. Moving a conversation to the trash revokes these links immediately; recovering the conversation does not republish them.

Decisions confirmed during the design interview.
