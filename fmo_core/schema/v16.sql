-- Seeded block times were stored in the database server's local time when it
-- ran outside UTC. Applying this migration to an existing database also runs
-- `repair_seeded_block_times`, which rewrites them in UTC and queues a rebuild
-- of the session times dated from them.

INSERT INTO schema_version(version) VALUES (16);
