\ir repair_worker.sql

INSERT INTO federation_unix_time_clocks VALUES
    ('\x07', 5, ARRAY[0, 1, 2, 3], 3, TRUE),
    ('\x08', 5, ARRAY[0, 1, 2, 3], 3, FALSE);
DO $$ BEGIN
    IF (SELECT count(*) FROM session_time_repairs
        WHERE federation_id IN ('\x07', '\x08') AND block_height = -1 AND from_index = 0) <> 2 THEN
        RAISE EXCEPTION 'clock upgrade did not queue both repairs';
    END IF;
    IF NOT pg_temp.process_session_time_repair() OR NOT pg_temp.process_session_time_repair() THEN
        RAISE EXCEPTION 'clock upgrade repairs did not run';
    END IF;
END $$;

SET LOCAL TIME ZONE 'Pacific/Honolulu';
INSERT INTO sessions SELECT '\x07', i, '\x00' FROM generate_series(1, 5) i;
INSERT INTO unix_time_votes VALUES
    ('\x07', 1, 0, 2, 1704067320, 5),
    ('\x07', 2, 0, 0, 1704067380, 5),
    ('\x07', 2, 1, 0, 1704067440, 5),
    ('\x07', 2, 2, 3, 1704067500, 6),
    ('\x07', 2, 3, 7, 1704067500, 5),
    ('\x07', 3, 0, 1, 1704067500, 5),
    ('\x07', 5, 0, 3, 253402300799, -1);
INSERT INTO block_times VALUES (22001, '2024-01-02');
INSERT INTO block_height_votes VALUES ('\x07', 4, 0, 0, 22001);

SELECT record_new_session('\x07', i) FROM generate_series(1, 5) i ORDER BY i;
DO $$ BEGIN
    IF (SELECT estimated_session_timestamp FROM session_times
        WHERE federation_id = '\x07' AND session_index = 0) IS NOT NULL THEN
        RAISE EXCEPTION 'two out of four votes initialized a clock';
    END IF;
    IF (SELECT estimated_session_timestamp FROM session_times
        WHERE federation_id = '\x08' AND session_index = 0) IS NOT NULL THEN
        RAISE EXCEPTION 'legacy votes with ambiguous module instances were pooled';
    END IF;
    IF EXISTS (
        SELECT FROM session_times s
        JOIN (VALUES (1, '2024-01-01 00:00'::timestamp), (2, '2024-01-01 00:01'::timestamp),
                     (3, '2024-01-01 00:02'::timestamp), (4, '2024-01-01 00:02'::timestamp),
                     (5, '2024-01-01 00:02'::timestamp)) expected(i, t)
            ON expected.i = s.session_index
        WHERE s.federation_id = '\x07' AND s.estimated_session_timestamp IS DISTINCT FROM expected.t
    ) THEN
        RAISE EXCEPTION 'incorrect UTC quorum, quiet-peer carry, source filtering or out-of-range vote handling';
    END IF;
END $$;

-- Compare the upgraded legacy rows to the tagged rows fresh ingestion would
-- have accepted. In particular, the newer invalid row from guardian 0 must
-- not hide that guardian's earlier contribution to quorum on either path.
CREATE TEMP TABLE prior_clock_times AS TABLE session_times;
DELETE FROM unix_time_votes WHERE federation_id = '\x07' AND time_vote NOT BETWEEN 1231006505 AND time_vote_ceiling;
UPDATE unix_time_votes SET module_instance_id = 5 WHERE federation_id = '\x07' AND module_instance_id = -1;
DELETE FROM session_times WHERE federation_id = '\x07';
SELECT update_session_times('\x07', 0, 2);
SELECT update_session_times('\x07', 3, 5);
DO $$ BEGIN
    IF EXISTS (
        (SELECT * FROM session_times EXCEPT SELECT * FROM prior_clock_times)
        UNION ALL
        (SELECT * FROM prior_clock_times EXCEPT SELECT * FROM session_times)
    ) THEN
        RAISE EXCEPTION 'initial sync and chunked replay produced different clock times';
    END IF;
END $$;

-- After an interruption old activity can remain on days no session uses any
-- longer. Restarting from zero must visit both old and corrected buckets.
INSERT INTO federation_daily_activity VALUES ('\x07', '1970-01-01',1,1,1), ('\x07','2200-01-01',1,1,1);
DO $$ DECLARE cursor_day DATE; BEGIN
    FOR step IN 1..4 LOOP
        cursor_day := rebuild_next_activity_window('\x07', 0, cursor_day);
        EXIT WHEN cursor_day IS NULL;
    END LOOP;
    IF cursor_day IS NOT NULL OR EXISTS (SELECT FROM federation_daily_activity WHERE federation_id='\x07' AND day IN ('1970-01-01','2200-01-01')) THEN
        RAISE EXCEPTION 'stale activity survived a sparse date repair';
    END IF;
END $$;

INSERT INTO sessions VALUES ('\x09', 1, '\x00');
SELECT record_new_session('\x09', 1);
DO $$ BEGIN
    IF (SELECT estimated_session_timestamp FROM session_times
        WHERE federation_id = '\x09' AND session_index = 1) IS NOT NULL THEN
        RAISE EXCEPTION 'new session inherited an out-of-range legacy estimate';
    END IF;
END $$;

-- Only session 0 has a timestamp source. The observer clock then moves back:
-- the block time is still valid at its source, even above session 1's ceiling.
INSERT INTO federations VALUES ('\x0a', '\x00');
INSERT INTO sessions (federation_id, session_index, session, time_vote_ceiling)
    SELECT '\x0a', i, '\x00', 1704067200 - i FROM generate_series(0, 2) i;
INSERT INTO block_times VALUES (22002, '2024-01-01 00:00:00');
INSERT INTO block_height_votes VALUES ('\x0a', 0, 0, 0, 22002);
CREATE TEMP VIEW carry_history AS
    SELECT array_agg(estimated_session_timestamp ORDER BY session_index) AS times
    FROM session_times WHERE federation_id = '\x0a';
DO $$ DECLARE expected TIMESTAMP[]; BEGIN
    PERFORM record_new_session('\x0a', i) FROM generate_series(0, 2) i ORDER BY i;
    SELECT times INTO expected FROM carry_history;
    IF expected IS DISTINCT FROM array_fill(TIMESTAMP '2024-01-01', ARRAY[3]) THEN
        RAISE EXCEPTION 'incremental collection lost an inherited block time: %', expected;
    END IF;
    DELETE FROM session_times WHERE federation_id = '\x0a';
    PERFORM update_session_times('\x0a', 0, 2);
    IF (SELECT times FROM carry_history) IS DISTINCT FROM expected THEN
        RAISE EXCEPTION 'full rebuild differs from incremental collection';
    END IF;
    DELETE FROM session_times WHERE federation_id = '\x0a';
    PERFORM update_session_times('\x0a', 0, 1);
    PERFORM update_session_times('\x0a', 2, 2);
    IF (SELECT times FROM carry_history) IS DISTINCT FROM expected THEN
        RAISE EXCEPTION 'chunked rebuild differs from incremental collection';
    END IF;
END $$;

-- Run the same suffix and activity-window steps as the worker, using the
-- repair queued before upgrade. The unaffected prefix keeps its legacy day.
INSERT INTO block_times VALUES (22004, '2024-06-01 12:00:00');
DO $$ DECLARE job RECORD; cursor_day DATE; BEGIN
    SELECT * INTO job FROM claim_session_time_repair();
    IF job.fed IS DISTINCT FROM '\x0b'::bytea OR job.start_index IS DISTINCT FROM 1 THEN
        RAISE EXCEPTION 'late block did not claim the pending suffix';
    END IF;
    PERFORM update_session_times(job.fed, job.start_index, 2147483647);
    FOR step IN 1..4 LOOP
        cursor_day := rebuild_next_activity_window(job.fed, job.start_index, cursor_day);
        EXIT WHEN cursor_day IS NULL;
    END LOOP;
    IF cursor_day IS NOT NULL OR (SELECT estimated_session_timestamp FROM session_times
        WHERE federation_id = job.fed AND session_index = 1) IS DISTINCT FROM TIMESTAMP '2024-06-01 12:00:00' THEN
        RAISE EXCEPTION 'late block did not date session 1 or repair did not finish';
    END IF;
    IF (SELECT tx_count FROM federation_daily_activity WHERE federation_id = job.fed AND day = '2024-06-01') IS DISTINCT FROM 1
       OR (SELECT tx_count FROM federation_daily_activity WHERE federation_id = job.fed AND day = '2999-01-01') IS DISTINCT FROM 1 THEN
        RAISE EXCEPTION 'late-block repair did not move exactly one transaction to the corrected day';
    END IF;
    PERFORM finish_session_time_repair(job.fed, job.start_index, job.claimed_at);
END $$;
