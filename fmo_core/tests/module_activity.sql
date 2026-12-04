DO $$ BEGIN
    IF (SELECT count(*) FROM session_time_repairs
        WHERE federation_id IN ('\xaa', '\xbb') AND block_height = -1 AND from_index = 0) <> 2
       OR EXISTS (SELECT FROM federation_module_activity) THEN
        RAISE EXCEPTION 'module activity upgrade did not queue a bounded backfill';
    END IF;
END $$;

-- Follow the same date windows as the worker, including restarting a window.
CREATE FUNCTION pg_temp.rebuild_activity(fed BYTEA, from_index INTEGER) RETURNS VOID AS $$
DECLARE
    after_day DATE;
BEGIN
    PERFORM update_session_times(fed, from_index, 2147483647);
    PERFORM rebuild_next_activity_window(fed, from_index, NULL);
    LOOP
        after_day := rebuild_next_activity_window(fed, from_index, after_day);
        EXIT WHEN after_day IS NULL;
    END LOOP;
END;
$$ LANGUAGE plpgsql;

CREATE FUNCTION pg_temp.check_activity(
    fed BYTEA, bucket DATE, kind TEXT, raw_count BIGINT, raw_volume BIGINT,
    expected_user_count BIGINT, expected_user_volume BIGINT
) RETURNS VOID AS $$
BEGIN
    IF NOT EXISTS (
        SELECT FROM federation_module_activity a
        WHERE (a.federation_id, a.day, a.module, a.federation_count, a.federation_volume_msat, a.user_count, a.user_volume_msat)
            = (fed, bucket, kind, raw_count, raw_volume, expected_user_count, expected_user_volume)
    ) THEN
        RAISE EXCEPTION 'wrong activity in %, % for %', bucket, kind, fed;
    END IF;
END;
$$ LANGUAGE plpgsql;

SELECT pg_temp.rebuild_activity('\xaa', 0);
SELECT pg_temp.rebuild_activity('\xbb', 0);

SELECT pg_temp.check_activity('\xaa', '2024-06-01', 'ln', 2, 330, 0, 0);
SELECT pg_temp.check_activity('\xaa', '2024-06-02', 'ln', 1, 1100, 1, 1000);
SELECT pg_temp.check_activity('\xaa', '2024-06-03', 'ln', 1, 1000, 0, 0);
SELECT pg_temp.check_activity('\xaa', '2024-06-03', 'lnv2', 1, 91000, 2, 90000);
SELECT pg_temp.check_activity('\xaa', '2024-06-03', 'mintv2', 1, 600, 1, 600);
SELECT pg_temp.check_activity('\xaa', '2024-07-10', 'ln', 1, 220, 0, 0);
SELECT pg_temp.check_activity('\xaa', '2024-07-10', 'lnv2', 1, 50000, 0, 0);
SELECT pg_temp.check_activity('\xaa', '2024-07-10', 'walletv2', 2, 1100, 2, 800);
SELECT pg_temp.check_activity('\xaa', '2024-07-10', 'wallet', 1, 2500, 1, 2000);
SELECT pg_temp.check_activity('\xaa', '2024-07-10', 'other', 1, 0, 0, 0);
SELECT pg_temp.check_activity('\xbb', '2024-07-10', 'ln', 1, 220, 1, 200);

DO $$ BEGIN
    IF EXISTS (
        SELECT day, tx_count, funded_tx_count, volume_msat
        FROM session_range_activity('\xaa', 0, 3)
        EXCEPT
        SELECT day, tx_count, funded_tx_count, volume_msat
        FROM federation_daily_activity WHERE federation_id = '\xaa'
    ) THEN RAISE EXCEPTION 'module backfill changed the existing daily totals'; END IF;
END $$;

-- Wallet v2 discovers the deposit amount after the session was recorded.
UPDATE transaction_inputs SET amount_msat = 4910 WHERE federation_id = '\xaa' AND txid = '\x09' AND in_index = 0;
SELECT record_walletv2_activity_volume('\xaa', '\x09', 3, 4910);
SELECT pg_temp.check_activity('\xaa', '2024-07-10', 'walletv2', 2, 6010, 2, 5710);
DO $$ BEGIN
    IF NOT EXISTS (SELECT FROM federation_daily_activity
                   WHERE federation_id = '\xaa' AND day = '2024-07-10' AND volume_msat = 58730) THEN
        RAISE EXCEPTION 'wallet enrichment did not update the existing daily total';
    END IF;
END $$;
SELECT pg_temp.rebuild_activity('\xaa', 3);
SELECT pg_temp.check_activity('\xaa', '2024-07-10', 'walletv2', 2, 6010, 2, 5710);

-- Completing older decoded rows can change which day gets the user operation.
UPDATE transaction_outputs
SET ln_contract_interaction_kind = 'fund', ln_contract_id = '\xff', amount_msat = 300
WHERE federation_id = '\xaa' AND txid = '\x02';
SELECT pg_temp.rebuild_activity('\xaa', 0);
SELECT pg_temp.check_activity('\xaa', '2024-06-01', 'ln', 2, 330, 1, 300);
SELECT pg_temp.check_activity('\xaa', '2024-06-02', 'ln', 1, 1100, 0, 0);

-- Sessions dated by a carried-forward estimate move when their block appears.
INSERT INTO sessions (federation_id, session_index, session) VALUES ('\xaa', 4, '\x00');
INSERT INTO block_height_votes VALUES ('\xaa', 4, 0, 0, 701005);
INSERT INTO transactions VALUES ('\x0e', '\xaa', 4, 1, '\x00');
INSERT INTO transaction_inputs (federation_id, txid, in_index, kind, amount_msat)
VALUES ('\xaa', '\x0e', 0, 'mint', 700);
SELECT record_new_session('\xaa', 4);
SELECT pg_temp.check_activity('\xaa', '2024-07-10', 'mint', 1, 700, 1, 700);
INSERT INTO block_times VALUES (701005, '2024-07-11');
SELECT pg_temp.rebuild_activity('\xaa', 4);
SELECT pg_temp.check_activity('\xaa', '2024-07-11', 'mint', 1, 700, 1, 700);
DO $$ BEGIN
    IF EXISTS (SELECT FROM federation_module_activity
               WHERE federation_id = '\xaa' AND day = '2024-07-10' AND module = 'mint') THEN
        RAISE EXCEPTION 'the old activity bucket was left behind after timestamp repair';
    END IF;
END $$;
