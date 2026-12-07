-- Run this batch inside one transaction with foreign_keys off on this
-- connection. Check PRAGMA foreign_key_check before committing.

-- Nodes: the native mode and disk growth capabilities follow the native
-- backend, and no journal cache remains to size.
ALTER TABLE nodes DROP COLUMN native_mode_protocol;
ALTER TABLE nodes DROP COLUMN disk_growth_protocol;
ALTER TABLE nodes DROP COLUMN storage_memory_cache_mi_b;

-- Placements: environments never move, so every placement is an execution.
-- Foreign keys are off here: delete a move destination's attempt explicitly.
DELETE FROM attempts WHERE id IN (SELECT id FROM placements WHERE role='destination');
DELETE FROM placements WHERE role='destination';
ALTER TABLE placements DROP COLUMN role;

-- Records: node backups and disk grants have no reader or writer.
DELETE FROM records WHERE kind IN ('node-backups','node-disk-grants');
DROP INDEX IF EXISTS records_node_backups_run;

-- Retirements: one request deletes a retired disk, whatever its attempts.
UPDATE records SET data=json_remove(data,'$.diskAttempts')
WHERE kind='environment-retirements' AND json_type(data,'$.diskAttempts') IS NOT NULL;

-- Run checkpoints: no move recovery is ever reserved.
UPDATE run_checkpoints SET state=json_remove(state,'$.moveRecoveryReservation')
WHERE json_type(state,'$.moveRecoveryReservation') IS NOT NULL;

PRAGMA user_version=41;
