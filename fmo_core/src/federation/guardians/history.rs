use std::collections::{BTreeMap, HashSet};

use axum::extract::{Path, Query, State};
use axum::Json;
use chrono::{DateTime, DurationRound, NaiveDateTime, TimeDelta, Utc};
use fedimint_core::config::FederationId;
use fedimint_core::encoding::Encodable;
use fmo_api_types::{
    FederationLiveHealth, GuardianHealthBucket, GuardianHealthHistory, GuardianHealthSeries,
    GuardianHealthWindow, GuardianLiveStatus, GuardianPeerView,
};
use serde::Deserialize;
use serde_json::Value;

use crate::federation::guardians::MAX_HEALTH_ROUND;
use crate::federation::observer::FederationObserver;
use crate::federation::pace::SILENT_POLL_INTERVAL;

const LAST_ONLINE_LOOKBACK_DAYS: i64 = 90;

const GUARDIANS_CTE: &str = "WITH RECURSIVE guardians AS (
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
     )";

/// Buckets in the window, the span of one and its `date_trunc` unit
fn window_buckets(window: GuardianHealthWindow) -> (u32, TimeDelta, &'static str) {
    match window {
        GuardianHealthWindow::Day => (24, TimeDelta::hours(1), "hour"),
        GuardianHealthWindow::Week => (7 * 24, TimeDelta::hours(1), "hour"),
        GuardianHealthWindow::Month => (30, TimeDelta::days(1), "day"),
    }
}

/// The first bucket's start, so the window ends with the current bucket
fn window_start(now: DateTime<Utc>, window: GuardianHealthWindow) -> DateTime<Utc> {
    let (count, bucket, _) = window_buckets(window);
    let current = now
        .duration_trunc(bucket)
        .expect("Hours and days divide the epoch evenly");
    current - bucket * (count as i32 - 1)
}

/// Splits a slow poll over the buckets it stands for, up to the next poll
fn spread_polls(
    sampled: Vec<GuardianHealthBucket>,
    bucket: TimeDelta,
    start: DateTime<Utc>,
    end: DateTime<Utc>,
) -> Vec<GuardianHealthBucket> {
    let bucket_s = bucket.num_seconds().max(1) as u64;
    let max_reach = SILENT_POLL_INTERVAL.as_secs().div_ceil(bucket_s).max(1);
    let polled: HashSet<DateTime<Utc>> = sampled.iter().map(|bucket| bucket.start).collect();
    let mut spread = BTreeMap::new();
    for sample in sampled {
        let per_poll = sample.polled_s / u64::from(sample.samples.max(1));
        let reach = per_poll.div_ceil(bucket_s).clamp(1, max_reach);
        let (polled_s, online_s) = (sample.polled_s / reach, sample.online_s / reach);
        for step in 1..reach {
            let slot = sample.start + bucket * step as i32;
            if slot >= end || polled.contains(&slot) {
                break;
            }
            if slot >= start {
                spread.insert(
                    slot,
                    GuardianHealthBucket {
                        start: slot,
                        samples: 0,
                        online_samples: 0,
                        polled_s,
                        online_s,
                        avg_latency_ms: None,
                    },
                );
            }
        }
        if sample.start >= start {
            spread.insert(
                sample.start,
                GuardianHealthBucket {
                    polled_s,
                    online_s,
                    ..sample
                },
            );
        }
    }
    spread.into_values().collect()
}

fn ratio(part: i64, whole: i64) -> Option<f32> {
    (whole > 0).then(|| part as f32 / whole as f32)
}

fn window_latency_ms(buckets: impl IntoIterator<Item = (i64, i64)>) -> Option<f32> {
    let (sum, samples) = buckets
        .into_iter()
        .filter(|&(_, samples)| samples > 0)
        .fold(
            (0i64, 0i64),
            |(sum, samples), (bucket_sum, bucket_samples)| {
                (
                    sum.saturating_add(bucket_sum),
                    samples.saturating_add(bucket_samples),
                )
            },
        );
    ratio(sum, samples)
}

fn non_negative(value: i64) -> u64 {
    u64::try_from(value).unwrap_or(0)
}

fn clamp_u32(value: i64) -> u32 {
    u32::try_from(value.max(0)).unwrap_or(u32::MAX)
}

struct ReportedStatus {
    session_count: Option<u64>,
    peers_online: Option<u64>,
    peers_offline: Option<u64>,
    peers_flagged: Option<u64>,
    scheduled_shutdown: Option<u64>,
    peers: Vec<GuardianPeerView>,
}

fn reported_status(status: &Value) -> ReportedStatus {
    let federation = status.get("federation");
    let number = |key: &str| federation.and_then(|f| f.get(key)).and_then(Value::as_u64);
    let mut peers: Vec<GuardianPeerView> = federation
        .and_then(|f| f.get("status_by_peer"))
        .and_then(Value::as_object)
        .map(|by_peer| {
            by_peer
                .iter()
                .filter_map(|(peer, view)| {
                    Some(GuardianPeerView {
                        peer_id: peer.parse().ok()?,
                        connected: view.get("connection_status")?.as_str()? == "connected",
                        flagged: view
                            .get("flagged")
                            .and_then(Value::as_bool)
                            .unwrap_or(false),
                        last_contribution: view.get("last_contribution").and_then(Value::as_u64),
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    peers.sort_by_key(|peer| peer.peer_id);
    ReportedStatus {
        session_count: number("session_count"),
        peers_online: number("peers_online"),
        peers_offline: number("peers_offline"),
        peers_flagged: number("peers_flagged"),
        scheduled_shutdown: number("scheduled_shutdown"),
        peers,
    }
}

impl FederationObserver {
    pub async fn guardian_health_history(
        &self,
        federation_id: FederationId,
        window: GuardianHealthWindow,
    ) -> anyhow::Result<GuardianHealthHistory> {
        self.ensure_observed(federation_id).await?;
        let now = Utc::now();
        let start = window_start(now, window);
        let (bucket_count, bucket, unit) = window_buckets(window);
        let end = start + bucket * bucket_count as i32;
        let lead = TimeDelta::from_std(SILENT_POLL_INTERVAL)?
            .checked_sub(&bucket)
            .unwrap_or_default()
            .max(TimeDelta::zero());
        let id = federation_id.consensus_encode_to_vec();
        let connection = self.connection().await?;

        let rows = connection
            .query(
                &format!(
                    "{GUARDIANS_CTE}
                     SELECT g.guardian_id,
                            b.bucket,
                            b.samples,
                            b.online_samples,
                            b.polled_s,
                            b.online_s,
                            b.latency_samples,
                            b.latency_sum_ms
                     FROM guardians g
                     CROSS JOIN LATERAL (
                         SELECT date_trunc($3, h.hour) AS bucket,
                                SUM(h.samples)::bigint AS samples,
                                SUM(h.online_samples)::bigint AS online_samples,
                                SUM(h.polled_s)::bigint AS polled_s,
                                SUM(h.online_s)::bigint AS online_s,
                                SUM(h.latency_samples)::bigint AS latency_samples,
                                SUM(h.latency_sum_ms)::bigint AS latency_sum_ms
                         FROM guardian_health_hourly h
                         WHERE h.federation_id = $1
                           AND h.guardian_id = g.guardian_id
                           AND h.hour >= $2
                         GROUP BY 1
                     ) b
                     WHERE g.guardian_id IS NOT NULL
                     ORDER BY g.guardian_id, b.bucket"
                ),
                &[&id, &(start - lead).naive_utc(), &unit],
            )
            .await?;

        let last_online = connection
            .query(
                &format!(
                    "{GUARDIANS_CTE}
                     SELECT g.guardian_id,
                            (SELECT MAX(h.hour)
                             FROM guardian_health_hourly h
                             WHERE h.federation_id = $1
                               AND h.guardian_id = g.guardian_id
                               AND h.hour >= $2
                               AND h.online_samples > 0) AS last_online_hour
                     FROM guardians g
                     WHERE g.guardian_id IS NOT NULL
                     ORDER BY g.guardian_id"
                ),
                &[
                    &id,
                    &(now - TimeDelta::days(LAST_ONLINE_LOOKBACK_DAYS)).naive_utc(),
                ],
            )
            .await?;

        let mut guardians: Vec<GuardianHealthSeries> = last_online
            .iter()
            .map(|row| GuardianHealthSeries {
                guardian_id: row.get::<_, i32>("guardian_id") as u16,
                uptime_pct: None,
                avg_latency_ms: None,
                last_online_hour: row
                    .get::<_, Option<NaiveDateTime>>("last_online_hour")
                    .map(|hour| hour.and_utc()),
                buckets: Vec::new(),
            })
            .collect();

        let mut latency: Vec<Vec<(i64, i64)>> = vec![Vec::new(); guardians.len()];
        for row in &rows {
            let guardian_id = row.get::<_, i32>("guardian_id") as u16;
            let Some(index) = guardians
                .iter()
                .position(|series| series.guardian_id == guardian_id)
            else {
                continue;
            };
            let series = &mut guardians[index];
            let bucket_start = row.get::<_, NaiveDateTime>("bucket").and_utc();
            let latency_samples: i64 = row.get("latency_samples");
            let latency_sum_ms: i64 = row.get("latency_sum_ms");
            if bucket_start >= start {
                latency[index].push((latency_sum_ms, latency_samples));
            }
            series.buckets.push(GuardianHealthBucket {
                start: bucket_start,
                samples: clamp_u32(row.get("samples")),
                online_samples: clamp_u32(row.get("online_samples")),
                polled_s: non_negative(row.get("polled_s")),
                online_s: non_negative(row.get("online_s")),
                avg_latency_ms: ratio(latency_sum_ms, latency_samples),
            });
        }

        for (series, latency) in guardians.iter_mut().zip(latency) {
            series.buckets = spread_polls(std::mem::take(&mut series.buckets), bucket, start, end);
            let polled: u64 = series.buckets.iter().map(|b| b.polled_s).sum();
            let online: u64 = series.buckets.iter().map(|b| b.online_s).sum();
            series.uptime_pct = ratio(online as i64, polled as i64).map(|share| share * 100.0);
            series.avg_latency_ms = window_latency_ms(latency);
        }

        Ok(GuardianHealthHistory {
            window,
            bucket_seconds: bucket.num_seconds() as u32,
            start,
            bucket_count,
            generated_at: now,
            guardians,
        })
    }

    pub async fn guardian_live_health(
        &self,
        federation_id: FederationId,
    ) -> anyhow::Result<FederationLiveHealth> {
        self.ensure_observed(federation_id).await?;
        let now = Utc::now();
        let since = (now - TimeDelta::hours(1)).naive_utc();
        let polled_since =
            (now - TimeDelta::from_std(SILENT_POLL_INTERVAL + MAX_HEALTH_ROUND)?).naive_utc();
        let rows = self
            .connection()
            .await?
            .query(
                &format!(
                    "{GUARDIANS_CTE}
                     SELECT g.guardian_id,
                            polled.time AS polled_at,
                            polled.poll_interval_s,
                            answered.time AS answered_at,
                            answered.latency_ms,
                            answered.status
                     FROM guardians g
                     LEFT JOIN LATERAL (
                         SELECT h.time, COALESCE(h.poll_interval_s, 60) AS poll_interval_s
                         FROM guardian_health h
                         WHERE h.federation_id = $1
                           AND h.guardian_id = g.guardian_id
                           AND h.time >= $3
                         ORDER BY h.time DESC
                         LIMIT 1
                     ) polled ON true
                     LEFT JOIN LATERAL (
                         SELECT h.time, h.latency_ms, h.status
                         FROM guardian_health h
                         WHERE h.federation_id = $1
                           AND h.guardian_id = g.guardian_id
                           AND h.time >= $2
                           AND h.status IS NOT NULL
                         ORDER BY h.time DESC
                         LIMIT 1
                     ) answered ON true
                     WHERE g.guardian_id IS NOT NULL
                     ORDER BY g.guardian_id"
                ),
                &[
                    &federation_id.consensus_encode_to_vec(),
                    &since,
                    &polled_since,
                ],
            )
            .await?;

        let guardians = rows
            .iter()
            .map(|row| {
                let status = row
                    .get::<_, Option<Value>>("status")
                    .map(|status| reported_status(&status));
                GuardianLiveStatus {
                    guardian_id: row.get::<_, i32>("guardian_id") as u16,
                    polled_at: row
                        .get::<_, Option<NaiveDateTime>>("polled_at")
                        .map(|time| time.and_utc()),
                    poll_interval_s: row
                        .get::<_, Option<i32>>("poll_interval_s")
                        .and_then(|seconds| u32::try_from(seconds).ok()),
                    answered_at: row
                        .get::<_, Option<NaiveDateTime>>("answered_at")
                        .map(|time| time.and_utc()),
                    latency_ms: row
                        .get::<_, Option<i32>>("latency_ms")
                        .and_then(|ms| u32::try_from(ms).ok()),
                    session_count: status.as_ref().and_then(|s| s.session_count),
                    peers_online: status.as_ref().and_then(|s| s.peers_online),
                    peers_offline: status.as_ref().and_then(|s| s.peers_offline),
                    peers_flagged: status.as_ref().and_then(|s| s.peers_flagged),
                    scheduled_shutdown: status.as_ref().and_then(|s| s.scheduled_shutdown),
                    peers: status.map(|s| s.peers).unwrap_or_default(),
                }
            })
            .collect();

        Ok(FederationLiveHealth {
            generated_at: now,
            guardians,
        })
    }
}

#[derive(Debug, Deserialize)]
pub(in crate::federation) struct HistoryParams {
    window: Option<GuardianHealthWindow>,
}

pub(in crate::federation) async fn get_guardian_health_history(
    Path(federation_id): Path<FederationId>,
    Query(params): Query<HistoryParams>,
    State(state): State<crate::AppState>,
) -> crate::error::Result<Json<GuardianHealthHistory>> {
    Ok(Json(
        state
            .federation_observer
            .guardian_health_history(
                federation_id,
                params.window.unwrap_or(GuardianHealthWindow::Week),
            )
            .await?,
    ))
}

pub(in crate::federation) async fn get_guardian_live_health(
    Path(federation_id): Path<FederationId>,
    State(state): State<crate::AppState>,
) -> crate::error::Result<Json<FederationLiveHealth>> {
    Ok(Json(
        state
            .federation_observer
            .guardian_live_health(federation_id)
            .await?,
    ))
}

#[cfg(test)]
mod tests;
