-- Map the federation's selected clock to its configured peers. Clock
-- instances are independent; the worker registers the lowest usable instance.
CREATE TABLE federation_unix_time_clocks (
    federation_id BYTEA PRIMARY KEY REFERENCES federations (federation_id),
    module_instance_id INTEGER NOT NULL,
    voters INTEGER[] NOT NULL,
    quorum INTEGER NOT NULL CHECK (quorum > 0 AND quorum <= cardinality(voters)),
    -- Before v14 votes had no module instance. Use them only for federations
    -- that had exactly one source for Unix time votes.
    accept_legacy BOOLEAN NOT NULL
);

-- Record the acceptance window once. PostgreSQL evaluates a stable default
-- once for pre-existing rows; both legacy tables use this migration's time.
-- A projector replay reads the session's original ceiling, not its wall clock.
CREATE FUNCTION observer_time_vote_ceiling() RETURNS BIGINT LANGUAGE sql STABLE AS $$
    SELECT floor(extract(epoch FROM transaction_timestamp()))::bigint + 86400;
$$;
ALTER TABLE sessions ADD COLUMN time_vote_ceiling BIGINT NOT NULL DEFAULT observer_time_vote_ceiling();

ALTER TABLE unix_time_votes ADD COLUMN module_instance_id INTEGER NOT NULL DEFAULT -1;
ALTER TABLE unix_time_votes ALTER COLUMN module_instance_id DROP DEFAULT;
ALTER TABLE unix_time_votes ADD COLUMN time_vote_ceiling BIGINT NOT NULL DEFAULT observer_time_vote_ceiling();

-- Each per-peer lookup takes at most one row, even for legacy clocks whose
-- latest vote is outside the observer's supported date range.
CREATE INDEX unix_time_votes_latest
    ON unix_time_votes (federation_id, module_instance_id, proposer, session_index DESC, item_index DESC)
    INCLUDE (time_vote) WHERE time_vote BETWEEN 1231006505 AND time_vote_ceiling;

CREATE FUNCTION observer_session_time_in_range(candidate TIMESTAMP, ceiling BIGINT) RETURNS BOOLEAN AS $$
    SELECT candidate BETWEEN TIMESTAMP '2009-01-03 18:15:05'
        AND (to_timestamp(ceiling) AT TIME ZONE 'UTC');
$$ LANGUAGE sql IMMUTABLE;

CREATE FUNCTION session_quorum_time(fed BYTEA, target_session INTEGER) RETURNS TIMESTAMP AS $$
    SELECT to_timestamp(candidate.time_vote) AT TIME ZONE 'UTC'
    FROM federation_unix_time_clocks clock
    CROSS JOIN LATERAL (
        SELECT latest.time_vote
        FROM unnest(clock.voters) AS voter(proposer)
        CROSS JOIN LATERAL (
            -- One indexed seek per voter and possible source. A vote for
            -- another module never replaces a peer's vote for this clock.
            SELECT vote.time_vote
            FROM unnest(ARRAY[clock.module_instance_id, CASE WHEN clock.accept_legacy THEN -1 END])
                AS source(module_instance_id)
            CROSS JOIN LATERAL (
                SELECT v.time_vote, v.session_index, v.item_index
                FROM unix_time_votes v
                WHERE v.federation_id = fed AND v.module_instance_id = source.module_instance_id
                  AND v.proposer = voter.proposer AND v.session_index <= target_session
                  AND v.time_vote BETWEEN 1231006505 AND v.time_vote_ceiling
                ORDER BY v.session_index DESC, v.item_index DESC
                LIMIT 1
            ) vote
            ORDER BY vote.session_index DESC, vote.item_index DESC
            LIMIT 1
        ) latest
        -- Fedimint selects the quorum-th highest of the latest per-peer votes.
        ORDER BY latest.time_vote DESC
        OFFSET (clock.quorum - 1)
        LIMIT 1
    ) candidate
    WHERE clock.federation_id = fed;
$$ LANGUAGE sql STABLE;

-- A derived estimate may come from an earlier session with a higher ceiling.
-- Only legacy estimates still need the predecessor range check.
ALTER TABLE session_times ADD COLUMN bounded_estimate BOOLEAN NOT NULL DEFAULT FALSE;

-- Both repair phases must start from the same predecessor. If the nearest
-- one is unusable, return NULL rather than searching past it.
CREATE FUNCTION session_time_predecessor(fed BYTEA, from_index INTEGER)
RETURNS TIMESTAMP LANGUAGE sql STABLE AS $$
    SELECT CASE WHEN st.bounded_estimate
                  OR observer_session_time_in_range(st.estimated_session_timestamp, s.time_vote_ceiling)
                THEN st.estimated_session_timestamp END
    FROM session_times st JOIN sessions s USING (federation_id, session_index)
    WHERE st.federation_id = fed AND st.session_index < from_index
    ORDER BY st.session_index DESC
    LIMIT 1;
$$;

CREATE OR REPLACE FUNCTION update_session_times(fed BYTEA, from_index INTEGER, to_index INTEGER)
RETURNS VOID AS $$
BEGIN
    PERFORM lock_federation_read_models(fed);

    INSERT INTO session_times (federation_id, session_index, block_height, estimated_session_timestamp, bounded_estimate)
    WITH proposer_votes AS (
        SELECT session_index, proposer, MAX(height_vote) AS height
        FROM block_height_votes
        WHERE height_vote >= 0 AND federation_id = fed AND session_index BETWEEN from_index AND to_index
        GROUP BY session_index, proposer
    ),
    session_heights AS (
        SELECT DISTINCT ON (session_index) session_index, height
        FROM proposer_votes
        GROUP BY session_index, height
        ORDER BY session_index, COUNT(*) DESC, height DESC
    )
    SELECT fed,
           s.session_index,
           sh.height,
           GREATEST(
               MAX(COALESCE(session_quorum_time(fed, s.session_index),
                            CASE WHEN observer_session_time_in_range(bt.timestamp, s.time_vote_ceiling)
                                 THEN bt.timestamp END))
                   OVER (ORDER BY s.session_index ROWS BETWEEN UNBOUNDED PRECEDING AND CURRENT ROW),
               (SELECT session_time_predecessor(fed, from_index))
           ),
           TRUE
    FROM sessions s
    LEFT JOIN session_heights sh ON sh.session_index = s.session_index
    LEFT JOIN block_times bt ON bt.block_height = sh.height
    WHERE s.federation_id = fed AND s.session_index BETWEEN from_index AND to_index
    ON CONFLICT (federation_id, session_index) DO UPDATE
        SET bounded_estimate = TRUE,
            block_height = EXCLUDED.block_height,
            estimated_session_timestamp = EXCLUDED.estimated_session_timestamp
        WHERE NOT session_times.bounded_estimate OR (session_times.block_height, session_times.estimated_session_timestamp)
            IS DISTINCT FROM (EXCLUDED.block_height, EXCLUDED.estimated_session_timestamp);
END;
$$ LANGUAGE plpgsql;

-- Pick a populated window rather than walking across empty calendar years.
-- Without a usable predecessor, any populated day may need recounting.
CREATE FUNCTION rebuild_next_activity_window(fed BYTEA, from_index INTEGER, resume_day DATE)
RETURNS DATE LANGUAGE plpgsql AS $$
DECLARE
    first_day DATE;
    stop_day DATE;
BEGIN
    PERFORM lock_federation_read_models(fed);
    IF resume_day IS NULL THEN
        resume_day := COALESCE(session_time_predecessor(fed, from_index)::date, '-infinity'::date);
    END IF;
    SELECT LEAST(
        (SELECT MIN(day) FROM federation_daily_activity WHERE federation_id = fed AND day >= resume_day),
        (SELECT MIN(estimated_session_timestamp)::date FROM session_times
         WHERE federation_id = fed AND estimated_session_timestamp >= resume_day)
    ) INTO first_day;
    IF first_day IS NULL THEN RETURN NULL; END IF;
    -- Outside the supported range only old buckets remain after a full repair.
    -- Bound the normal window to a month and avoid arithmetic on extreme dates.
    stop_day := CASE WHEN first_day < DATE '2009-01-03' THEN DATE '2009-01-03'
                     WHEN first_day <= (statement_timestamp() AT TIME ZONE 'UTC')::date + 1
                     THEN first_day + 31 END;
    PERFORM rebuild_daily_activity_days(fed, first_day, stop_day);
    RETURN stop_day;
END;
$$;

-- The worker registers clocks before claiming the queued repairs. Start at
-- zero to clear any old carry-forward timestamp and the related daily activity.
SELECT schedule_read_model_rebuild(f.federation_id, 0)
FROM federations f
WHERE EXISTS (SELECT 1 FROM unix_time_votes v WHERE v.federation_id = f.federation_id)
   OR f.federation_id IN (SELECT federation_id FROM block_height_votes WHERE height_vote < 0);
-- Wrapped heights cannot arrive. Keep -1: it is also the rebuild job we just queued.
DELETE FROM session_time_repairs WHERE block_height < -1;

INSERT INTO schema_version(version) VALUES (14);
