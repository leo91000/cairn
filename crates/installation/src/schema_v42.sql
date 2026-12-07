-- Run this batch inside one transaction with foreign_keys off on this
-- connection. Check PRAGMA foreign_key_check before committing.
-- Each block brings one area to its fresh definition. A table that changes
-- its columns or constraints is copied, dropped and recreated with the exact
-- fresh statement, so an upgraded schema matches a new installation.

-- Records and KV: typed tables hold the kinds and keys these guards once
-- excluded, no current writer produces them, and Db::put still refuses the
-- typed record kinds. Drop the guards that only blocked older writers. An
-- earlier rebuild left the live kv table with an extra named constraint, so
-- recreate both tables from their fresh definitions.
CREATE TEMP TABLE v42_records AS SELECT id,kind,data,updated_at FROM records;
DROP TABLE records;
CREATE TABLE records(id TEXT PRIMARY KEY,kind TEXT NOT NULL,data TEXT NOT NULL,updated_at INTEGER NOT NULL);
INSERT INTO records SELECT * FROM temp.v42_records;
DROP TABLE temp.v42_records;
CREATE INDEX records_kind ON records(kind,updated_at DESC);

CREATE TEMP TABLE v42_kv AS SELECT key,data,expires FROM kv;
DROP TABLE kv;
CREATE TABLE kv(key TEXT PRIMARY KEY,data TEXT NOT NULL,expires INTEGER);
INSERT INTO kv SELECT * FROM temp.v42_kv;
DROP TABLE temp.v42_kv;

PRAGMA user_version=42;
