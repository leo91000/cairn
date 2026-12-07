-- Run this batch inside one transaction with foreign_keys off on this
-- connection. Check PRAGMA foreign_key_check before committing.

-- Nodes: the native mode and disk growth capabilities follow the native
-- backend, and no journal cache remains to size.
ALTER TABLE nodes DROP COLUMN native_mode_protocol;
ALTER TABLE nodes DROP COLUMN disk_growth_protocol;
ALTER TABLE nodes DROP COLUMN storage_memory_cache_mi_b;

PRAGMA user_version=41;
