use std::collections::{BTreeMap, HashMap};
use std::io::Write;
use std::time::{Duration, Instant};

use anyhow::{anyhow, Context};
use axum::extract::{Path, State};
use axum::Json;
use chrono::{DateTime, NaiveDateTime, TimeDelta};
use fedimint_api_client::api::{DynGlobalApi, FederationApiExt, StatusResponse};
use fedimint_core::config::{ClientConfig, FederationId};
use fedimint_core::core::ModuleInstanceId;
use fedimint_core::encoding::Encodable;
use fedimint_core::endpoint_constants::{API_ANNOUNCEMENTS_ENDPOINT, STATUS_ENDPOINT};
use fedimint_core::module::ApiRequestErased;
use fedimint_core::net::api_announcement::SignedApiAnnouncement;
use fedimint_core::util::SafeUrl;
use fedimint_core::{NumPeers, PeerId};
use fedimint_wallet_common::endpoint_constants::BLOCK_COUNT_LOCAL_ENDPOINT;
use fmo_api_types::{FederationHealth, GuardianHealth, GuardianHealthLatest};
use futures::future::join_all;
use futures::{stream, StreamExt};
use postgres_from_row::FromRow;
use tracing::info;

use crate::federation::endpoints::verify_and_merge_announcements;
use crate::federation::list::{Silence, MIN_POLLED_SILENT_HOURS, PRESUMED_SHUT_DOWN_AFTER};
use crate::federation::observer::{federation_filter, federation_id_from_db, FederationObserver};
use crate::federation::pace::{GuardianPace, SILENT_POLL_INTERVAL};
use crate::util::{module_instance_id, query};

mod history;
pub(super) use history::{get_guardian_health_history, get_guardian_live_health};

impl FederationObserver {
    pub async fn monitor_health(
        &self,
        federation_id: FederationId,
        config: ClientConfig,
    ) -> anyhow::Result<()> {
        let block_source = BlockHeightSource::of(&config);
        let peer_ids: Vec<PeerId> = config.global.api_endpoints.keys().copied().collect();

        let pace = self.guardian_silence.pace(federation_id);
        let mut offline_since = self.health_offline_since(federation_id).await?;
        pace.publish(offline_since);
        let mut poll_interval =
            health_poll_interval(offline_since.map(|since| chrono::Utc::now().naive_utc() - since));
        if poll_interval != ONLINE_POLL_INTERVAL {
            log_poll_interval(poll_interval, offline_since);
        }

        loop {
            let poll_started = tokio::time::Instant::now();
            let mut api = match self.federation_api(&config.global) {
                Ok(api) => api,
                Err(err) => {
                    tracing::warn!(%federation_id, %err, "No guardian API client for health poll; skipping sample");
                    rest_until_due(&pace, poll_started, poll_interval).await;
                    continue;
                }
            };

            let mut peer_status_responses = poll_guardians(&api, &peer_ids, block_source).await;
            if poll_interval != ONLINE_POLL_INTERVAL
                && !peer_status_responses
                    .iter()
                    .any(|(_, status, ..)| status.is_some())
            {
                tokio::time::sleep(BACKED_OFF_RETRY_DELAY).await;
                match self.federation_api(&config.global) {
                    Ok(current) => api = current,
                    Err(err) => {
                        tracing::warn!(%federation_id, %err, "No current guardian API client for health retry; reusing this round's client");
                    }
                }
                peer_status_responses = poll_guardians(&api, &peer_ids, block_source).await;
            }
            let any_answered = peer_status_responses
                .iter()
                .any(|(_, status, ..)| status.is_some());

            let timestamp = chrono::Utc::now().naive_utc();
            offline_since = if any_answered {
                None
            } else {
                offline_since.or(Some(timestamp))
            };
            let next_interval = health_poll_interval(offline_since.map(|since| timestamp - since));
            pace.publish(offline_since);

            let mut conn = self.connection().await?;
            let dbtx = conn.transaction().await?;
            for (peer_id, status, software_version, block_height, api_latency) in
                peer_status_responses
            {
                dbtx.execute(
                    "INSERT INTO guardian_health (
                        federation_id,
                        time,
                        guardian_id,
                        status,
                        block_height,
                        latency_ms,
                        software_version,
                        poll_interval_s
                    ) VALUES ($1, $2, $3, $4, $5, $6, $7, $8)",
                    &[
                        &federation_id.consensus_encode_to_vec(),
                        &timestamp,
                        &(peer_id.to_usize() as i32),
                        &status.map(|s| serde_json::to_value(s).expect("Can be serialized")),
                        &block_height.and_then(|height| i32::try_from(height).ok()),
                        &api_latency,
                        &software_version,
                        &(next_interval.as_secs() as i32),
                    ],
                )
                .await?;
            }
            dbtx.commit().await?;
            drop(conn);

            if next_interval != poll_interval {
                log_poll_interval(next_interval, offline_since);
                poll_interval = next_interval;
            }
            rest_until_due(&pace, poll_started, poll_interval).await;
        }
    }

    /// Refreshes signed routes off the health path; the next poll uses them
    pub async fn monitor_guardian_endpoints(
        &self,
        federation_id: FederationId,
        config: ClientConfig,
    ) -> anyhow::Result<()> {
        let peer_ids: Vec<PeerId> = config.global.api_endpoints.keys().copied().collect();
        let mut pace = self.guardian_silence.pace(federation_id);
        let mut next_target = 0;
        let mut announcement_cursors = AnnouncementCursors::default();
        loop {
            let round_started = tokio::time::Instant::now();
            let (old_peers, active_api) = match self.selected_api(&config.global) {
                Ok((peers, api)) => (peers, Some(api)),
                Err(error) => {
                    tracing::warn!(%federation_id, %error, "Could not construct active guardian discovery client");
                    (self.latest_api_peers(federation_id, &config.global), None)
                }
            };
            let canonical_api = match self.federation_api_without_announcements(&config.global) {
                Ok(api) => Some(api),
                Err(error) => {
                    tracing::warn!(%federation_id, %error, "Could not construct canonical guardian recovery client");
                    None
                }
            };
            if active_api.is_none() && canonical_api.is_none() {
                anyhow::bail!("no guardian route set is available for endpoint discovery");
            }
            let window = discovery_targets(
                &peer_ids,
                &old_peers,
                &config.global,
                next_target,
                MAX_ANNOUNCEMENT_REQUESTS_PER_ROUND,
            );
            let mut updated = self
                .get_guardian_endpoints(federation_id)
                .unwrap_or_default();
            let mut changed = false;
            let external_io = self.external_io.clone();
            let requests = window.targets.iter().copied().filter_map(|target| {
                let api = match target.route {
                    DiscoveryRoute::Active => active_api.as_ref().or(canonical_api.as_ref()),
                    DiscoveryRoute::Canonical => canonical_api.as_ref(),
                }
                .cloned();
                api.map(|api| (target, api))
            });
            let mut queries = stream::iter(requests)
                .map(|(target, api)| {
                    let external_io = external_io.clone();
                    async move {
                        let result = tokio::time::timeout(ANNOUNCEMENT_QUERY_TIMEOUT, async {
                            let _permit = external_io.acquire_owned().await?;
                            api.request_single_peer::<serde_json::Value>(
                                API_ANNOUNCEMENTS_ENDPOINT.to_owned(),
                                ApiRequestErased::default(),
                                target.peer_id,
                            )
                            .await
                            .map_err(anyhow::Error::from)
                        })
                        .await;
                        (target, result)
                    }
                })
                .buffer_unordered(MAX_CONCURRENT_ANNOUNCEMENT_QUERIES);
            let deadline = tokio::time::sleep(ANNOUNCEMENT_DISCOVERY_TIMEOUT);
            tokio::pin!(deadline);
            let mut completed_requests = 0;
            let mut answered = false;

            loop {
                let item = tokio::select! {
                    item = queries.next() => item,
                    () = &mut deadline => {
                        tracing::debug!(%federation_id, "Guardian endpoint discovery round reached its deadline");
                        break;
                    }
                };
                let Some((target, result)) = item else {
                    break;
                };
                completed_requests += 1;
                let answering_peer = target.peer_id;
                let value = match result {
                    Ok(Ok(value)) => {
                        answered = true;
                        value
                    }
                    Ok(Err(error)) => {
                        tracing::debug!(%federation_id, %answering_peer, %error, "Failed to fetch guardian endpoint announcements");
                        continue;
                    }
                    Err(_) => {
                        tracing::debug!(%federation_id, %answering_peer, "Guardian endpoint announcement request timed out");
                        continue;
                    }
                };
                let Some(admitted) = admit_announcements(value, &config.global) else {
                    tracing::warn!(%federation_id, %answering_peer, "Ignoring malformed guardian endpoint announcement response");
                    continue;
                };
                if admitted.rejected > 0 {
                    tracing::warn!(%federation_id, %answering_peer, rejected = admitted.rejected, limit = MAX_ANNOUNCEMENT_BYTES, "Skipping oversized or malformed guardian endpoint announcements");
                }
                let announcement_window =
                    announcement_cursors.window(target, admitted.announcements);
                if announcement_window.total_known > MAX_ANNOUNCEMENTS_VERIFIED_PER_RESPONSE {
                    tracing::debug!(
                        %federation_id,
                        %answering_peer,
                        known_announcements = announcement_window.total_known,
                        verified_this_response = announcement_window.announcements.len(),
                        "Processing a rotating bounded guardian announcement window"
                    );
                }
                let (next, response_changed) = verify_and_merge_announcements(
                    federation_id,
                    &config.global,
                    &updated,
                    &announcement_window.announcements,
                );
                updated = next;
                changed |= response_changed;
            }
            next_target = window.next_start(completed_requests);

            if changed {
                self.update_guardian_endpoints(federation_id, &updated)
                    .await?;
            }
            if answered {
                pace.report_answer();
            }
            pace.rest(round_started, ANNOUNCEMENT_REFRESH_INTERVAL)
                .await;
        }
    }

    async fn health_offline_since(
        &self,
        federation_id: FederationId,
    ) -> anyhow::Result<Option<NaiveDateTime>> {
        Ok(self
            .connection()
            .await?
            .query_one(
                "SELECT COALESCE(
                     MAX(hour) FILTER (WHERE online_samples > 0) + INTERVAL '1 hour',
                     MIN(hour)
                 )
                 FROM guardian_health_hourly
                 WHERE federation_id = $1",
                &[&federation_id.consensus_encode_to_vec()],
            )
            .await?
            .get(0))
    }

    pub async fn get_guardian_health(
        &self,
        federation_id: FederationId,
    ) -> anyhow::Result<BTreeMap<PeerId, GuardianHealth>> {
        self.ensure_observed(federation_id).await?;

        let health_rows = query::<GuardianHealthRow>(
            &self.connection().await?,
            // This CTE emulates PostgreSQL's missing index skip-scan.
            // language=postgresql
            "WITH RECURSIVE window_bounds AS (
                 -- Samples are stored in UTC
                 SELECT NOW() AT TIME ZONE 'UTC' - INTERVAL '30 days' AS since,
                        date_trunc('hour', NOW() AT TIME ZONE 'UTC' - INTERVAL '30 days') + INTERVAL '1 hour' AS rollup_from
             ),
             guardians AS (
                 SELECT (SELECT h.guardian_id
                         FROM guardian_health h
                         WHERE h.federation_id = $1
                         ORDER BY h.guardian_id
                         LIMIT 1) AS guardian_id
               UNION ALL
                 SELECT (SELECT h.guardian_id
                         FROM guardian_health h
                         WHERE h.federation_id = $1
                           AND h.guardian_id > g.guardian_id
                         ORDER BY h.guardian_id
                         LIMIT 1)
                 FROM guardians g
                 WHERE g.guardian_id IS NOT NULL
             )
             SELECT
                g.guardian_id,
                latest.block_height,
                -- Reported by the guardian: clamped, so an absurd value
                -- can't fail the whole federation's health. NULL (no answer
                -- in the window) must stay NULL, and GREATEST/LEAST skip NULLs:
                -- unguarded, an offline guardian would read as online at session 0.
                CASE WHEN latest.status IS NOT NULL THEN
                    LEAST(GREATEST((latest.status -> 'federation' ->> 'session_count')::numeric, 0),
                          4294967295)::bigint
                END AS session_count,
                latest.software_version,
                last30d.uptime,
                last30d.latency_ms
             FROM guardians g
             -- The latest answer within the window, the same rule as
             -- `get_guardian_health_summary`
             LEFT JOIN LATERAL (
                 SELECT h.block_height, h.status, h.software_version
                 FROM guardian_health h
                 WHERE h.federation_id = $1
                   AND h.guardian_id = g.guardian_id
                   AND h.time >= (now() AT TIME ZONE 'UTC') - INTERVAL '5 minutes'
                   AND h.status -> 'federation' ->> 'session_count' IS NOT NULL
                 ORDER BY h.time DESC
                 LIMIT 1
             ) latest ON true
             -- Whole hours of the window come from the hourly rollup, the
             -- partial first hour from the raw samples. Same result as
             -- aggregating all raw samples of the last 30 days. Uptime weights
             -- each sample by its poll interval, so the sparser samples of a
             -- federation that was offline (see `health_poll_interval`) don't
             -- raise it.
             INNER JOIN (
                 SELECT
                     guardian_id,
                     (SUM(online_s)::decimal / SUM(polled_s)::decimal * 100)::real AS uptime,
                     COALESCE((SUM(latency_sum_ms)::decimal / NULLIF(SUM(latency_samples), 0))::real, 0) AS latency_ms
                 FROM (
                     SELECT h.guardian_id, h.polled_s, h.online_s, h.latency_samples, h.latency_sum_ms
                     FROM guardian_health_hourly h, window_bounds b
                     WHERE h.federation_id = $1 AND h.hour >= b.rollup_from
                   UNION ALL
                     SELECT raw.guardian_id,
                            COALESCE(raw.poll_interval_s, 60),
                            CASE WHEN raw.status IS NOT NULL THEN COALESCE(raw.poll_interval_s, 60) ELSE 0 END,
                            (raw.latency_ms IS NOT NULL)::int,
                            COALESCE(raw.latency_ms, 0)
                     FROM guardian_health raw, window_bounds b
                     WHERE raw.federation_id = $1 AND raw.time > b.since AND raw.time < b.rollup_from
                 ) samples
                 GROUP BY guardian_id
             ) last30d ON g.guardian_id = last30d.guardian_id
             WHERE g.guardian_id IS NOT NULL",
            &[&federation_id.consensus_encode_to_vec()],
        )
        .await?;

        let our_block_height = self.last_fetched_block_height().await?;
        let max_session = health_rows
            .iter()
            .filter_map(|row| row.session_count)
            .max()
            .map_or(0, clamp_to_u32);

        Ok(health_rows
            .into_iter()
            .map(|row| {
                let latest = if let Some(session_count) = row.session_count {
                    let block_height = row
                        .block_height
                        .and_then(|height| u32::try_from(height).ok());
                    let session_count = clamp_to_u32(session_count);
                    Some(GuardianHealthLatest {
                        block_height,
                        block_outdated: block_height
                            .zip(our_block_height)
                            .is_some_and(|(height, ours)| ours.saturating_sub(height) > 6),
                        session_count,
                        session_outdated: max_session.saturating_sub(session_count) > 1,
                    })
                } else {
                    None
                };

                let health = GuardianHealth {
                    avg_uptime: row.uptime,
                    avg_latency: row.latency_ms,
                    software_version: row.software_version,
                    latest,
                };

                (PeerId::new(row.guardian_id as u16), health)
            })
            .collect())
    }

    /// Health of every federation, or of just `only`
    pub async fn get_guardian_health_summary(
        &self,
        only: Option<FederationId>,
    ) -> anyhow::Result<BTreeMap<FederationId, FederationHealth>> {
        guardian_health_summary(&self.connection().await?, only).await
    }
}

// The recursive CTE emulates PostgreSQL's missing index skip-scan.
const GUARDIANS: &str = "WITH RECURSIVE guardians AS (
                     SELECT target.federation_id,
                            (SELECT hh.guardian_id
                             FROM guardian_health_hourly hh
                             WHERE hh.federation_id = target.federation_id
                             ORDER BY hh.guardian_id
                             LIMIT 1) AS guardian_id
                     FROM UNNEST($1::bytea[]) AS target(federation_id)
                   UNION ALL
                     SELECT g.federation_id,
                            (SELECT hh.guardian_id
                             FROM guardian_health_hourly hh
                             WHERE hh.federation_id = g.federation_id
                               AND hh.guardian_id > g.guardian_id
                             ORDER BY hh.guardian_id
                             LIMIT 1)
                     FROM guardians g
                     WHERE g.guardian_id IS NOT NULL
                 )";

/// Federations unanswered for 30 days; `lookback` bounds the search for `since`
pub(crate) async fn silence(
    client: &impl deadpool_postgres::GenericClient,
    federations: &[FederationId],
    now: u64,
    lookback: Duration,
) -> anyhow::Result<HashMap<FederationId, Silence>> {
    if federations.is_empty() {
        return Ok(HashMap::new());
    }
    let current_hour = DateTime::from_timestamp(i64::try_from(now - now % 3600)?, 0)
        .context("Silence window out of range")?
        .naive_utc();
    let window_start = current_hour - TimeDelta::from_std(PRESUMED_SHUT_DOWN_AFTER)?;
    let search_start = window_start - TimeDelta::from_std(lookback)?;
    let ids = federations
        .iter()
        .map(|id| id.consensus_encode_to_vec())
        .collect::<Vec<_>>();
    let mut polled = HashMap::new();
    for row in client
        .query(
            &format!(
                "{GUARDIANS}
                 SELECT g.federation_id,
                        COUNT(DISTINCT covered.hour) FILTER (WHERE covered.hour < $3)
                 FROM guardians g
                 JOIN LATERAL (
                     SELECT hh.hour, hh.online_samples,
                            hh.polled_s / (GREATEST(hh.samples, 1) * 3600.0) AS poll_hours
                     FROM guardian_health_hourly hh
                     WHERE hh.federation_id = g.federation_id AND hh.guardian_id = g.guardian_id
                       AND hh.hour >= $2
                 ) recent ON true
                 CROSS JOIN LATERAL (
                     SELECT GREATEST(1, LEAST($4::int + 1,
                         CEIL(recent.poll_hours)::int + (recent.poll_hours > 1)::int
                     )) AS polled_hours
                 ) reach
                 CROSS JOIN LATERAL generate_series(
                     recent.hour,
                     recent.hour + (reach.polled_hours - 1) * INTERVAL '1 hour',
                     INTERVAL '1 hour'
                 ) AS covered(hour)
                 WHERE g.guardian_id IS NOT NULL
                 GROUP BY g.federation_id
                 HAVING NOT bool_or(recent.online_samples > 0)"
            ),
            &[&ids, &window_start, &current_hour, &MAX_POLLED_HOURS],
        )
        .await?
    {
        let hours = u32::try_from(row.get::<_, i64>(1))?;
        if hours >= MIN_POLLED_SILENT_HOURS {
            polled.insert(row.get::<_, Vec<u8>>(0), hours);
        }
    }
    if polled.is_empty() {
        return Ok(HashMap::new());
    }
    let candidates = polled.keys().cloned().collect::<Vec<_>>();
    let mut silent = HashMap::with_capacity(candidates.len());
    for row in client
        .query(
            &format!(
                "{GUARDIANS}
                 SELECT g.federation_id,
                        extract(epoch FROM COALESCE(MAX(answered.hour) + INTERVAL '1 hour',
                                                    GREATEST(MIN(first.hour), $3)))::bigint
                 FROM guardians g
                 LEFT JOIN LATERAL (
                     SELECT hh.hour FROM guardian_health_hourly hh
                     WHERE hh.federation_id = g.federation_id AND hh.guardian_id = g.guardian_id
                       AND hh.online_samples > 0 AND hh.hour < $2 AND hh.hour >= $3
                     ORDER BY hh.hour DESC
                     LIMIT 1
                 ) answered ON true
                 LEFT JOIN LATERAL (
                     SELECT hh.hour FROM guardian_health_hourly hh
                     WHERE hh.federation_id = g.federation_id AND hh.guardian_id = g.guardian_id
                     ORDER BY hh.hour
                     LIMIT 1
                 ) first ON true
                 WHERE g.guardian_id IS NOT NULL
                 GROUP BY g.federation_id"
            ),
            &[&candidates, &window_start, &search_start],
        )
        .await?
    {
        let id = row.get::<_, Vec<u8>>(0);
        silent.insert(
            federation_id_from_db(&id)?,
            Silence {
                since: u64::try_from(row.get::<_, i64>(1)).context("Silence starts before 1970")?,
                polled_hours: polled[&id],
            },
        );
    }
    Ok(silent)
}

pub(crate) async fn guardian_health_summary(
    client: &impl deadpool_postgres::GenericClient,
    only: Option<FederationId>,
) -> anyhow::Result<BTreeMap<FederationId, FederationHealth>> {
    #[derive(FromRow)]
    struct FederationHealthRow {
        federation_id: Vec<u8>,
        guardians: i32,
        online_guardians: i32,
    }

    let federations = query::<FederationHealthRow>(
        client,
        // This CTE emulates PostgreSQL's missing index skip-scan.
        // language=postgresql
        "WITH RECURSIVE guardians AS (
                 SELECT f.federation_id,
                        (SELECT h.guardian_id
                         FROM guardian_health h
                         WHERE h.federation_id = f.federation_id
                         ORDER BY h.guardian_id
                         LIMIT 1) AS guardian_id
                 FROM federations f
                 WHERE $1::bytea IS NULL OR f.federation_id = $1
               UNION ALL
                 SELECT g.federation_id,
                        (SELECT h.guardian_id
                         FROM guardian_health h
                         WHERE h.federation_id = g.federation_id
                           AND h.guardian_id > g.guardian_id
                         ORDER BY h.guardian_id
                         LIMIT 1)
                 FROM guardians g
                 WHERE g.guardian_id IS NOT NULL
             )
             SELECT
                g.federation_id,
                COUNT(*)::int as guardians,
                COUNT(answered.time)::int as online_guardians
             FROM guardians g
             -- Online means answered within the window, not on the latest poll:
             -- one missed poll must not flip a federation at its threshold
             LEFT JOIN LATERAL (
                 SELECT h.time
                 FROM guardian_health h
                 WHERE h.federation_id = g.federation_id
                   AND h.guardian_id = g.guardian_id
                   AND h.time >= (now() AT TIME ZONE 'UTC') - INTERVAL '5 minutes'
                   AND h.status -> 'federation' ->> 'session_count' IS NOT NULL
                 ORDER BY h.time DESC
                 LIMIT 1
             ) answered ON true
             WHERE g.guardian_id IS NOT NULL
             GROUP BY g.federation_id",
        &[&federation_filter(only)],
    )
    .await?;

    federations
        .into_iter()
        .map(|federation| {
            let federation_id = FederationId(bitcoin::hashes::Hash::from_byte_array(
                federation
                    .federation_id
                    .try_into()
                    .map_err(|_| anyhow!("Invalid federation id in DB"))?,
            ));

            if federation.guardians == 1 {
                return Ok((
                    federation_id,
                    if federation.online_guardians == 1 {
                        FederationHealth::Online
                    } else {
                        FederationHealth::Offline
                    },
                ));
            }

            let threshold = NumPeers::from(federation.guardians as usize).threshold();
            let online = federation.online_guardians as usize;

            #[allow(clippy::comparison_chain)]
            if online > threshold {
                Ok((federation_id, FederationHealth::Online))
            } else if online == threshold {
                Ok((federation_id, FederationHealth::Degraded))
            } else {
                Ok((federation_id, FederationHealth::Offline))
            }
        })
        .collect()
}

fn clamp_to_u32(value: i64) -> u32 {
    u32::try_from(value.max(0)).unwrap_or(u32::MAX)
}

const WALLETV2_CONSENSUS_BLOCK_COUNT_ENDPOINT: &str = "consensus_block_count";
const WALLETV2_CONFIRMATION_FINALITY_DELAY: u64 = 6;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BlockHeightSource {
    WalletLocal(ModuleInstanceId),
    WalletV2Consensus(ModuleInstanceId),
}

impl BlockHeightSource {
    fn of(config: &ClientConfig) -> Option<Self> {
        module_instance_id(config, "wallet")
            .map(Self::WalletLocal)
            .or_else(|| module_instance_id(config, "walletv2").map(Self::WalletV2Consensus))
    }

    fn instance(self) -> ModuleInstanceId {
        match self {
            Self::WalletLocal(instance) | Self::WalletV2Consensus(instance) => instance,
        }
    }

    fn endpoint(self) -> &'static str {
        match self {
            Self::WalletLocal(_) => BLOCK_COUNT_LOCAL_ENDPOINT,
            Self::WalletV2Consensus(_) => WALLETV2_CONSENSUS_BLOCK_COUNT_ENDPOINT,
        }
    }

    fn block_height(self, response: serde_json::Value) -> Option<u32> {
        let block_count = match self {
            Self::WalletLocal(_) => {
                u64::from(serde_json::from_value::<Option<u32>>(response).ok()??)
            }
            Self::WalletV2Consensus(_) => {
                let count = serde_json::from_value::<u64>(response).ok()?;
                if count == 0 {
                    return None;
                }
                count.saturating_add(WALLETV2_CONFIRMATION_FINALITY_DELAY)
            }
        };
        u32::try_from(block_count.saturating_sub(1)).ok()
    }
}

const ONLINE_POLL_INTERVAL: Duration = Duration::from_secs(60);
const ANNOUNCEMENT_REFRESH_INTERVAL: Duration = Duration::from_secs(5 * 60);
const ANNOUNCEMENT_QUERY_TIMEOUT: Duration = Duration::from_secs(5);
const ANNOUNCEMENT_DISCOVERY_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_CONCURRENT_ANNOUNCEMENT_QUERIES: usize = 4;
const MAX_ANNOUNCEMENT_REQUESTS_PER_ROUND: usize = 64;
const MAX_ANNOUNCEMENTS_VERIFIED_PER_RESPONSE: usize = 64;
const MAX_ANNOUNCEMENT_BYTES: usize = 4 * 1024;

struct LimitedWriter {
    remaining: usize,
}

impl Write for LimitedWriter {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        if bytes.len() > self.remaining {
            return Err(std::io::Error::other("JSON exceeds admission limit"));
        }
        self.remaining -= bytes.len();
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn json_fits_admission_limit(value: &serde_json::Value, limit: usize) -> bool {
    serde_json::to_writer(LimitedWriter { remaining: limit }, value).is_ok()
}

struct AdmittedAnnouncements {
    announcements: BTreeMap<PeerId, SignedApiAnnouncement>,
    rejected: usize,
}

/// Members' announcements within the size limit; `None` if not a JSON map
fn admit_announcements(
    value: serde_json::Value,
    global: &fedimint_core::config::GlobalClientConfig,
) -> Option<AdmittedAnnouncements> {
    let serde_json::Value::Object(entries) = value else {
        return None;
    };
    let keys = global.broadcast_public_keys.as_ref();
    let mut admitted = AdmittedAnnouncements {
        announcements: BTreeMap::new(),
        rejected: 0,
    };
    for (key, entry) in entries {
        let Some(peer_id) = key.parse::<u16>().ok().map(PeerId::from).filter(|peer_id| {
            global.api_endpoints.contains_key(peer_id)
                && keys.is_some_and(|keys| keys.contains_key(peer_id))
        }) else {
            continue;
        };
        if !json_fits_admission_limit(&entry, MAX_ANNOUNCEMENT_BYTES) {
            admitted.rejected += 1;
            continue;
        }
        match serde_json::from_value::<SignedApiAnnouncement>(entry) {
            Ok(announcement) => {
                admitted.announcements.insert(peer_id, announcement);
            }
            Err(_) => admitted.rejected += 1,
        }
    }
    Some(admitted)
}

struct AnnouncementWindow {
    announcements: BTreeMap<PeerId, SignedApiAnnouncement>,
    next_start: usize,
    total_known: usize,
}

#[derive(Default)]
struct AnnouncementCursors(std::collections::HashMap<DiscoveryTarget, usize>);

impl AnnouncementCursors {
    fn window(
        &mut self,
        source: DiscoveryTarget,
        announcements: BTreeMap<PeerId, SignedApiAnnouncement>,
    ) -> AnnouncementWindow {
        let start = self.0.get(&source).copied().unwrap_or(0);
        let window = bounded_announcement_window(
            announcements,
            start,
            MAX_ANNOUNCEMENTS_VERIFIED_PER_RESPONSE,
        );
        self.0.insert(source, window.next_start);
        window
    }
}

/// Up to `limit` announcements, starting at a rotating offset
fn bounded_announcement_window(
    announcements: BTreeMap<PeerId, SignedApiAnnouncement>,
    start: usize,
    limit: usize,
) -> AnnouncementWindow {
    let mut known = announcements.into_iter().collect::<Vec<_>>();
    let total_known = known.len();
    if total_known == 0 {
        return AnnouncementWindow {
            announcements: BTreeMap::new(),
            next_start: 0,
            total_known,
        };
    }
    let start = start % total_known;
    known.rotate_left(start);
    let count = limit.min(total_known);
    let announcements = known.into_iter().take(count).collect();
    AnnouncementWindow {
        announcements,
        next_start: (start + count.max(1)) % total_known,
        total_known,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum DiscoveryRoute {
    Active,
    Canonical,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct DiscoveryTarget {
    peer_id: PeerId,
    route: DiscoveryRoute,
}

#[derive(Debug, PartialEq, Eq)]
struct DiscoveryWindow {
    targets: Vec<DiscoveryTarget>,
    start: usize,
    total_targets: usize,
}

impl DiscoveryWindow {
    fn next_start(&self, completed_requests: usize) -> usize {
        if self.total_targets == 0 {
            return 0;
        }
        (self.start + completed_requests.max(1)) % self.total_targets
    }
}

/// A rotating window of active and canonical targets, so no peer starves
fn discovery_targets(
    peer_ids: &[PeerId],
    active: &BTreeMap<PeerId, SafeUrl>,
    global: &fedimint_core::config::GlobalClientConfig,
    start: usize,
    limit: usize,
) -> DiscoveryWindow {
    let mut all = Vec::with_capacity(peer_ids.len().saturating_mul(2));
    for &peer_id in peer_ids {
        all.push(DiscoveryTarget {
            peer_id,
            route: DiscoveryRoute::Active,
        });
        let canonical = global.api_endpoints.get(&peer_id).map(|peer| &peer.url);
        if active.get(&peer_id) != canonical {
            all.push(DiscoveryTarget {
                peer_id,
                route: DiscoveryRoute::Canonical,
            });
        }
    }
    if all.is_empty() || limit == 0 {
        return DiscoveryWindow {
            targets: Vec::new(),
            start: 0,
            total_targets: all.len(),
        };
    }
    let start = start % all.len();
    let count = limit.min(all.len());
    let targets = (0..count)
        .map(|offset| all[(start + offset) % all.len()])
        .collect();
    DiscoveryWindow {
        targets,
        start,
        total_targets: all.len(),
    }
}

/// Hours one poll can stand for, at the slowest health poll interval
const MAX_POLLED_HOURS: i32 = SILENT_POLL_INTERVAL.as_secs().div_ceil(3600) as i32;
const BACKED_OFF_RETRY_DELAY: Duration = Duration::from_secs(30);
const GUARDIAN_REQUEST_TIMEOUT: Duration = Duration::from_secs(10);
/// Upper bound from a health round's start to its stored `time`: two rounds of
/// four sequential requests and the retry delay, plus a minute of slack
pub(crate) const MAX_HEALTH_ROUND: Duration = Duration::from_secs(
    8 * GUARDIAN_REQUEST_TIMEOUT.as_secs() + BACKED_OFF_RETRY_DELAY.as_secs() + 60,
);

/// Ends the wait a minute after this round once another loop got an answer
async fn rest_until_due(
    pace: &GuardianPace,
    poll_started: tokio::time::Instant,
    poll_interval: Duration,
) {
    tokio::select! {
        () = tokio::time::sleep_until(poll_started + poll_interval) => {}
        () = async {
            pace.answer_reported().await;
            tokio::time::sleep_until(poll_started + ONLINE_POLL_INTERVAL).await;
        } => {}
    }
}

fn health_poll_interval(offline_for: Option<TimeDelta>) -> Duration {
    match offline_for {
        Some(offline_for)
            if offline_for
                .to_std()
                .is_ok_and(|unanswered| unanswered >= PRESUMED_SHUT_DOWN_AFTER) =>
        {
            SILENT_POLL_INTERVAL
        }
        Some(offline_for) if offline_for >= TimeDelta::days(7) => Duration::from_secs(30 * 60),
        Some(offline_for) if offline_for >= TimeDelta::days(1) => Duration::from_secs(10 * 60),
        _ => ONLINE_POLL_INTERVAL,
    }
}

fn log_poll_interval(interval: Duration, offline_since: Option<NaiveDateTime>) {
    match offline_since {
        Some(since) if interval != ONLINE_POLL_INTERVAL => info!(
            "No guardian has answered since {since} or earlier, polling health every {} minutes",
            interval.as_secs() / 60
        ),
        _ => info!("A guardian answered again, polling health every minute"),
    }
}

async fn poll_guardians(
    api: &DynGlobalApi,
    peer_ids: &[PeerId],
    block_source: Option<BlockHeightSource>,
) -> Vec<(
    PeerId,
    Option<StatusResponse>,
    Option<String>,
    Option<u32>,
    Option<i32>,
)> {
    join_all(peer_ids.iter().map(|&peer_id| {
        let api = api.clone();
        async move {
            let status = tokio::time::timeout(
                GUARDIAN_REQUEST_TIMEOUT,
                api.request_single_peer(
                    STATUS_ENDPOINT.to_owned(),
                    ApiRequestErased::default(),
                    peer_id,
                ),
            )
            .await
            .ok()
            .and_then(Result::ok)
            .and_then(|json| serde_json::from_value::<StatusResponse>(json).ok());

            // TODO: Measure bitcoind response latency and caching.
            let start_time = Instant::now();
            let timed_status = tokio::time::timeout(
                GUARDIAN_REQUEST_TIMEOUT,
                api.request_single_peer::<StatusResponse>(
                    STATUS_ENDPOINT.to_owned(),
                    ApiRequestErased::default(),
                    peer_id,
                ),
            )
            .await;
            let api_latency = match timed_status {
                Ok(Ok(_)) => Some(start_time.elapsed().as_millis() as i32),
                _ => None,
            };
            let block_height = match block_source {
                Some(source) => tokio::time::timeout(
                    GUARDIAN_REQUEST_TIMEOUT,
                    api.with_module(source.instance()).request_single_peer(
                        source.endpoint().to_owned(),
                        ApiRequestErased::default(),
                        peer_id,
                    ),
                )
                .await
                .ok()
                .and_then(Result::ok)
                .and_then(|json| source.block_height(json)),
                None => None,
            };

            let software_version =
                tokio::time::timeout(GUARDIAN_REQUEST_TIMEOUT, api.fedimintd_version(peer_id))
                    .await
                    .ok()
                    .and_then(Result::ok)
                    .map(|version| version.trim().to_owned())
                    .filter(|version| !version.is_empty());

            (peer_id, status, software_version, block_height, api_latency)
        }
    }))
    .await
}

#[derive(FromRow)]
struct GuardianHealthRow {
    guardian_id: i32,
    block_height: Option<i32>,
    session_count: Option<i64>,
    software_version: Option<String>,
    uptime: f32,
    latency_ms: f32,
}

pub(super) async fn get_federation_health(
    Path(federation_id): Path<FederationId>,
    State(state): State<crate::AppState>,
) -> crate::error::Result<Json<BTreeMap<PeerId, GuardianHealth>>> {
    let guardian_health = state
        .federation_observer
        .get_guardian_health(federation_id)
        .await?;

    Ok(Json(guardian_health))
}

#[cfg(test)]
mod tests;
