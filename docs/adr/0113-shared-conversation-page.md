# Show a shared conversation as Cairn does

A conversation link opened a bare document: every message as plain text, every file as a
line. The people who receive a link have never seen Cairn, and this page is what they judge.

## Choices

A browser that opens the link now gets a page of the web app. It reads the conversation as
data from the same address and draws it with the components of a conversation, so formatting,
images, diagrams, PDFs and HTML pages look the same. The link does not change, and links
already sent get the new page. It publishes what the old one did: messages, answers to
questions and published files. It adds what the display needs: when each message and file was
sent, which files came with one answer or are versions of one file, and their type,
dimensions, duration, preview state and excerpt. It does not name the agent. Messages have
identifiers made for the link, since their own carry counters of the installation. Only the
cursor of earlier messages is one of these counters, as in the old document.

What a stranger's conversation contains must not meet the reader's own Cairn session. A
subdomain or a second domain would separate them, but links already sent point at Beacon. The
page is instead served with a `sandbox` policy without `allow-same-origin`. It runs in an
opaque origin on Beacon's address: no cookies, no storage, no account request. Its scripts
come only from the build.

`frame-ancestors` cannot name an opaque origin, so HTML deliverables need a second loader on
the user content domain that any page may frame. It is as isolated as the first, holds
nothing, and only shows what its own parent sends.

The page is a separate build. Sharing chunks with the app would have started the account shell
in it, or made the app heavier for everyone.

The old document stays, for readers without scripts, for programs that are not browsers, and
when Beacon is newer than the installation. Beacon answers the page without asking the
installation, which checks the link on every read of the conversation and its files.
