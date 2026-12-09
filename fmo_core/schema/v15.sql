-- Earlier Activity builds already applied this part of v15. Preserve their
-- rollups and repair queue when adding custody to an existing v15 database.
DO $activity_v15$
BEGIN
    IF EXISTS (SELECT 1 FROM schema_version WHERE version = 15) THEN
        RETURN;
    END IF;

-- One row per nonempty federation, UTC day, and module. Keep the raw and
-- user-facing counters in the same rollup so one read serves either metric.
CREATE TABLE federation_module_activity (
    federation_id BYTEA NOT NULL REFERENCES federations (federation_id),
    day DATE NOT NULL,
    module TEXT NOT NULL,
    federation_count BIGINT NOT NULL,
    federation_volume_msat BIGINT NOT NULL,
    user_count BIGINT NOT NULL,
    user_volume_msat BIGINT NOT NULL,
    PRIMARY KEY (federation_id, day, module)
);
CREATE INDEX federation_module_activity_day ON federation_module_activity (day);

-- Bounded lookups by contract while replaying or recording a funding output.
CREATE INDEX transaction_outputs_ln_funding
    ON transaction_outputs (federation_id, ln_contract_id)
    INCLUDE (txid, out_index)
    WHERE kind = 'ln' AND ln_contract_interaction_kind = 'fund' AND ln_contract_id IS NOT NULL;

-- Higher-priority kinds win when a transaction involves several modules. For
-- example, mint outputs from a Lightning claim belong to Lightning activity.
CREATE TYPE activity_module AS ENUM (
    'other', 'mint', 'mintv2', 'stability_pool', 'wallet', 'walletv2', 'ln', 'lnv2'
);

CREATE FUNCTION classify_activity_module(kind TEXT) RETURNS activity_module AS $$
    SELECT CASE WHEN kind IN ('mint', 'mintv2', 'stability_pool', 'wallet', 'walletv2', 'ln', 'lnv2')
                THEN kind::activity_module ELSE 'other'::activity_module END;
$$ LANGUAGE sql IMMUTABLE STRICT;

CREATE FUNCTION session_range_module_activity(
    fed BYTEA, from_index INTEGER, to_index INTEGER, from_day DATE, to_day DATE
) RETURNS TABLE (
    day DATE, module TEXT, federation_count BIGINT, funded_count BIGINT,
    federation_volume_msat BIGINT, user_count BIGINT, user_volume_msat BIGINT
) AS $$
    SELECT st.estimated_session_timestamp::date,
           contribution.module,
           SUM(contribution.federation_count)::bigint,
           SUM(contribution.funded_count)::bigint,
           SUM(contribution.federation_volume_msat)::bigint,
           SUM(contribution.user_count)::bigint,
           SUM(contribution.user_volume_msat)::bigint
    FROM transactions t
    JOIN session_times st USING (federation_id, session_index)
    CROSS JOIN LATERAL (
        SELECT MAX(classify_activity_module(i.kind)) AS module,
               COUNT(*) > 0 AS funded,
               SUM(i.amount_msat) AS volume,
               BOOL_OR(i.kind = 'wallet') AS has_wallet,
               BOOL_OR(i.kind = 'walletv2') AS has_walletv2,
               SUM(i.amount_msat) FILTER (WHERE i.kind = 'wallet') AS wallet_volume,
               SUM(i.amount_msat) FILTER (WHERE i.kind = 'walletv2') AS walletv2_volume
        FROM transaction_inputs i
        WHERE i.federation_id = t.federation_id AND i.txid = t.txid
    ) input
    CROSS JOIN LATERAL (
        WITH output_activity AS MATERIALIZED (
            SELECT o.kind, o.amount_msat,
                   CASE WHEN o.kind = 'ln' AND o.ln_contract_interaction_kind = 'fund'
                             AND o.ln_contract_id IS NOT NULL THEN NOT EXISTS (
                       SELECT 1
                       FROM transaction_outputs earlier
                       JOIN transactions funding USING (federation_id, txid)
                       WHERE earlier.federation_id = t.federation_id
                         AND earlier.kind = 'ln' AND earlier.ln_contract_interaction_kind = 'fund'
                         AND earlier.ln_contract_id = o.ln_contract_id
                         AND (funding.session_index, funding.item_index, funding.txid, earlier.out_index)
                             < (t.session_index, t.item_index, t.txid, o.out_index)
                   ) ELSE false END AS first_ln_funding
            FROM transaction_outputs o
            WHERE o.federation_id = t.federation_id AND o.txid = t.txid
        )
        SELECT MAX(classify_activity_module(kind)) AS module,
               SUM(amount_msat) FILTER (WHERE kind = 'wallet') AS wallet_volume,
               SUM(amount_msat) FILTER (WHERE kind = 'walletv2') AS walletv2_volume,
               COUNT(*) FILTER (WHERE first_ln_funding) AS ln_count,
               SUM(amount_msat) FILTER (WHERE first_ln_funding) AS ln_volume,
               COUNT(amount_msat) FILTER (WHERE kind = 'lnv2') AS lnv2_count,
               SUM(amount_msat) FILTER (WHERE kind = 'lnv2') AS lnv2_volume
        FROM output_activity
    ) output
    CROSS JOIN LATERAL (
        SELECT COALESCE(GREATEST(input.module, output.module), 'other') AS module
    ) primary_module
    CROSS JOIN LATERAL (
        SELECT primary_module.module NOT IN ('ln', 'lnv2') AND input.funded AS primary_user_operation,
               CASE primary_module.module
                   WHEN 'wallet' THEN CASE WHEN input.has_wallet THEN input.wallet_volume ELSE output.wallet_volume END
                   WHEN 'walletv2' THEN CASE WHEN input.has_walletv2 THEN input.walletv2_volume ELSE output.walletv2_volume END
                   ELSE input.volume
               END AS primary_user_volume
    ) user_tx
    CROSS JOIN LATERAL (
        VALUES
        (primary_module.module::text, 1, input.funded::integer, COALESCE(input.volume, 0),
         user_tx.primary_user_operation::integer,
         CASE WHEN user_tx.primary_user_operation THEN COALESCE(user_tx.primary_user_volume, 0) ELSE 0 END),
        ('ln', 0, 0, 0, output.ln_count, COALESCE(output.ln_volume, 0)),
        ('lnv2', 0, 0, 0, output.lnv2_count, COALESCE(output.lnv2_volume, 0))
    ) contribution(module, federation_count, funded_count, federation_volume_msat, user_count, user_volume_msat)
    WHERE t.federation_id = fed AND t.session_index BETWEEN from_index AND to_index
      AND st.estimated_session_timestamp IS NOT NULL
      AND (from_day IS NULL OR st.estimated_session_timestamp >= from_day)
      AND (to_day IS NULL OR st.estimated_session_timestamp < to_day)
      AND (contribution.federation_count > 0 OR contribution.user_count > 0)
    GROUP BY 1, 2;
$$ LANGUAGE sql STABLE;

-- Compute both rollups from the same scan and write them in the same
-- transaction. Ingest appends a new session; a repair replaces a date window.
CREATE FUNCTION append_activity_range(
    fed BYTEA, from_index INTEGER, to_index INTEGER, from_day DATE, to_day DATE
) RETURNS VOID AS $$
    WITH activity AS MATERIALIZED (
        SELECT * FROM session_range_module_activity(fed, from_index, to_index, from_day, to_day)
    ), module_buckets AS (
        INSERT INTO federation_module_activity AS a (
            federation_id, day, module, federation_count, federation_volume_msat, user_count, user_volume_msat
        )
        SELECT fed, day, module, federation_count, federation_volume_msat, user_count, user_volume_msat
        FROM activity
        ON CONFLICT (federation_id, day, module) DO UPDATE
           SET federation_count = a.federation_count + EXCLUDED.federation_count,
               federation_volume_msat = a.federation_volume_msat + EXCLUDED.federation_volume_msat,
               user_count = a.user_count + EXCLUDED.user_count,
               user_volume_msat = a.user_volume_msat + EXCLUDED.user_volume_msat
    )
    INSERT INTO federation_daily_activity AS a (federation_id, day, tx_count, funded_tx_count, volume_msat)
    SELECT fed, day, SUM(federation_count)::bigint, SUM(funded_count)::bigint,
           SUM(federation_volume_msat)::bigint
    FROM activity GROUP BY day
    ON CONFLICT (federation_id, day) DO UPDATE
       SET tx_count = a.tx_count + EXCLUDED.tx_count,
           funded_tx_count = a.funded_tx_count + EXCLUDED.funded_tx_count,
           volume_msat = a.volume_msat + EXCLUDED.volume_msat;
$$ LANGUAGE sql;

CREATE OR REPLACE FUNCTION record_new_session(fed BYTEA, idx INTEGER) RETURNS VOID AS $$
BEGIN
    PERFORM update_session_times(fed, idx, idx);
    PERFORM append_activity_range(fed, idx, idx, NULL, NULL);
END;
$$ LANGUAGE plpgsql;

CREATE OR REPLACE FUNCTION rebuild_daily_activity_days(fed BYTEA, from_day DATE, to_day DATE)
RETURNS VOID AS $$
DECLARE
    first_session INTEGER;
    last_session INTEGER;
BEGIN
    PERFORM lock_federation_read_models(fed);
    DELETE FROM federation_daily_activity
    WHERE federation_id = fed AND day >= from_day AND (to_day IS NULL OR day < to_day);
    DELETE FROM federation_module_activity
    WHERE federation_id = fed AND day >= from_day AND (to_day IS NULL OR day < to_day);
    SELECT MIN(session_index), MAX(session_index) INTO first_session, last_session
    FROM session_times
    WHERE federation_id = fed AND estimated_session_timestamp >= from_day
      AND (to_day IS NULL OR estimated_session_timestamp < to_day);
    IF first_session IS NOT NULL THEN
        PERFORM append_activity_range(fed, first_session, last_session, from_day, to_day);
    END IF;
END;
$$ LANGUAGE plpgsql;

-- Wallet v2 discovers deposit amounts after ingest. The caller invokes this
-- only when it changes the amount from unknown to known, in the same transaction.
CREATE FUNCTION record_walletv2_activity_volume(fed BYTEA, tx BYTEA, idx INTEGER, amount BIGINT)
RETURNS VOID AS $$
BEGIN
    PERFORM lock_federation_read_models(fed);
    UPDATE federation_daily_activity a
    SET volume_msat = a.volume_msat + amount
    FROM session_times st
    WHERE a.federation_id = fed AND st.federation_id = fed AND st.session_index = idx
      AND a.day = st.estimated_session_timestamp::date;

    WITH kinds AS (
        SELECT kind FROM transaction_inputs WHERE federation_id = fed AND txid = tx
        UNION ALL
        SELECT kind FROM transaction_outputs WHERE federation_id = fed AND txid = tx
    ), primary_module AS (
        SELECT MAX(classify_activity_module(kind)) AS module FROM kinds
    )
    UPDATE federation_module_activity a
    SET federation_volume_msat = a.federation_volume_msat + amount,
        user_volume_msat = a.user_volume_msat + CASE WHEN m.module = 'walletv2' THEN amount ELSE 0 END
    FROM session_times st, primary_module m
    WHERE a.federation_id = fed AND st.federation_id = fed AND st.session_index = idx
      AND a.day = st.estimated_session_timestamp::date AND a.module = m.module::text;
END;
$$ LANGUAGE plpgsql;

-- The worker rebuilds history in its existing bounded date windows. The
-- durable job also tells the activity API which federations are catching up.
PERFORM schedule_read_model_rebuild(f.federation_id, 0)
FROM federations f
WHERE EXISTS (SELECT 1 FROM transactions t WHERE t.federation_id = f.federation_id);

INSERT INTO schema_version(version) VALUES (15);
END;
$activity_v15$;

-- Activity requests need only the small, fixed part of each federation config.
-- The worker fills existing rows before serving requests.
CREATE TABLE IF NOT EXISTS federation_activity_sources (
    federation_id BYTEA PRIMARY KEY REFERENCES federations(federation_id) ON DELETE CASCADE,
    config_name TEXT,
    guardians INTEGER NOT NULL CHECK (guardians >= 0)
);

CREATE INDEX IF NOT EXISTS federation_activity_sources_guardians
    ON federation_activity_sources (guardians, federation_id);

CREATE TABLE IF NOT EXISTS observer_daily_custody (
    day DATE PRIMARY KEY,
    observed_at TIMESTAMPTZ NOT NULL,
    assets_msat BIGINT NOT NULL CHECK (assets_msat >= 0),
    reporting BIGINT NOT NULL CHECK (reporting > 0),
    unknown BIGINT NOT NULL CHECK (unknown >= 0)
);

ALTER TABLE observer_daily_custody ADD COLUMN IF NOT EXISTS observed_federations BIGINT
    CHECK (observed_federations >= 0);

-- Days the collector rebuilt from stored wallet flows instead of sampling.
ALTER TABLE observer_daily_custody ADD COLUMN IF NOT EXISTS estimated BOOLEAN NOT NULL DEFAULT false;

CREATE INDEX IF NOT EXISTS session_time_repairs_activity_pending ON session_time_repairs (federation_id)
    WHERE block_height = -1 OR attempted_at IS NOT NULL;

-- A federation's wallet balance is unknown while any of its wallet amounts is
-- unresolved. Such rows are rare, so every custody read checks these small
-- indexes instead of the federation's wallet history.
CREATE INDEX IF NOT EXISTS transaction_inputs_unresolved_wallet ON transaction_inputs (federation_id)
    WHERE kind = 'wallet' AND amount_msat IS NULL;
CREATE INDEX IF NOT EXISTS transaction_outputs_unresolved_wallet ON transaction_outputs (federation_id)
    WHERE kind = 'wallet' AND amount_msat IS NULL;
