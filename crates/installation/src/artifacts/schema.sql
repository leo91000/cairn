CREATE TABLE artifacts(
 chat_id TEXT NOT NULL REFERENCES conversations(id) ON DELETE CASCADE,
 key TEXT NOT NULL CHECK(length(CAST(key AS BLOB)) BETWEEN 1 AND 160),
 PRIMARY KEY(chat_id,key)
) WITHOUT ROWID;
CREATE TABLE artifact_versions(
 id TEXT PRIMARY KEY NOT NULL,
 chat_id TEXT NOT NULL,
 key TEXT NOT NULL,
 version INTEGER NOT NULL CHECK(version BETWEEN 1 AND 9007199254740991),
 message_id TEXT,
 title TEXT NOT NULL CHECK(length(CAST(title AS BLOB)) BETWEEN 1 AND 160),
 name TEXT NOT NULL,
 group_name TEXT NOT NULL CHECK(length(CAST(group_name AS BLOB))<=160),
 kind TEXT NOT NULL CHECK(kind IN ('image','video','audio','pdf','markdown','code','file')),
 media_type TEXT NOT NULL,
 size INTEGER NOT NULL CHECK(size BETWEEN 0 AND 536870912),
 digest TEXT,
 created_at INTEGER NOT NULL CHECK(created_at BETWEEN 0 AND 9007199254740991),
 url TEXT NOT NULL,
 preview_status TEXT NOT NULL CHECK(preview_status IN ('pending','ready','unavailable','none')),
 width INTEGER CHECK(width BETWEEN 0 AND 4294967295),
 height INTEGER CHECK(height BETWEEN 0 AND 4294967295),
 duration REAL CHECK(duration>=0 AND duration<=1.7976931348623157e308),
 excerpt TEXT,
 FOREIGN KEY(chat_id,key) REFERENCES artifacts(chat_id,key) ON DELETE CASCADE,
 UNIQUE(chat_id,key,version)
);
CREATE INDEX artifact_versions_chat ON artifact_versions(chat_id,created_at,id);
CREATE TABLE artifact_visibility(
 version_id TEXT PRIMARY KEY NOT NULL REFERENCES artifact_versions(id) ON DELETE CASCADE,
 visibility TEXT NOT NULL CHECK(visibility IN ('private','public')),
 public_token TEXT,
 public_url TEXT,
 CHECK((visibility='public' AND public_token IS NOT NULL AND public_url IS NOT NULL)
    OR (visibility='private' AND public_token IS NULL AND public_url IS NULL))
) WITHOUT ROWID;
CREATE UNIQUE INDEX artifact_visibility_public_token ON artifact_visibility(public_token) WHERE public_token IS NOT NULL;
