-- Only for disposable migration fixtures created by Store::open.
DROP TABLE conversation_group_members;
DROP TABLE conversation_groups;
DROP INDEX events_search_plans;
DROP INDEX account_snoozes_wait;
ALTER TABLE account_snoozes DROP COLUMN wake_on;
