-- Immutable revision metadata stays separate from the per-file diff bodies.
CREATE TABLE review_revisions (
    revision TEXT PRIMARY KEY,
    chat TEXT NOT NULL REFERENCES conversations(id) ON DELETE CASCADE,
    project TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
    project_revision TEXT NOT NULL,
    kind TEXT NOT NULL,
    metadata TEXT NOT NULL CHECK(json_valid(metadata))
);
CREATE INDEX review_by_chat ON review_revisions(chat, project, kind);

CREATE TABLE review_files (
    revision TEXT NOT NULL REFERENCES review_revisions(revision) ON DELETE CASCADE,
    path TEXT NOT NULL,
    fingerprint TEXT NOT NULL,
    patch TEXT NOT NULL,
    metadata TEXT NOT NULL CHECK(json_valid(metadata)),
    lines TEXT NOT NULL CHECK(json_valid(lines)),
    PRIMARY KEY (revision, path)
) WITHOUT ROWID;

CREATE TABLE review_marks (
    chat TEXT NOT NULL REFERENCES conversations(id) ON DELETE CASCADE,
    project TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
    account TEXT NOT NULL,
    fingerprint TEXT NOT NULL,
    patch TEXT NOT NULL,
    PRIMARY KEY (chat, project, account, fingerprint)
) WITHOUT ROWID;
CREATE INDEX review_by_patch ON review_marks(chat, project, account, patch);

CREATE TABLE review_batches (
    chat TEXT NOT NULL REFERENCES conversations(id) ON DELETE CASCADE,
    project TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
    project_revision TEXT NOT NULL,
    kind TEXT NOT NULL,
    account TEXT NOT NULL,
    version TEXT NOT NULL,
    sent TEXT,
    drafts TEXT NOT NULL CHECK(json_valid(drafts)),
    retired TEXT NOT NULL CHECK(json_valid(retired)),
    PRIMARY KEY (chat, project, project_revision, kind, account)
) WITHOUT ROWID;

-- One pointer per checkout. Baseline contents never enter manager storage.
CREATE TABLE review_baselines (
    chat TEXT NOT NULL REFERENCES conversations(id) ON DELETE CASCADE,
    project TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
    project_revision TEXT NOT NULL,
    turn TEXT NOT NULL,
    snapshot TEXT NOT NULL,
    digest TEXT,
    PRIMARY KEY (chat, project)
) WITHOUT ROWID;
