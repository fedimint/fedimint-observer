use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::ops::{Bound, RangeInclusive};
use std::time::Duration;

use anyhow::Context;
use chrono::{Days, NaiveDate, NaiveDateTime, Utc};
use deadpool_postgres::GenericClient;
use fedimint_core::config::FederationId;
use fedimint_core::encoding::Encodable;
use fedimint_core::{Amount, NumPeers};
use fmo_api_types::FederationHealth;
use tokio::time::sleep;
use tokio_postgres::IsolationLevel;
use tracing::{debug, info, warn};

use super::guardians::MAX_HEALTH_ROUND;
use super::list::{self, ActiveAssets};
use super::observer::{query_federations, FederationObserver};
use super::summary::{
    expiry_timestamp, query_meta_observations, wallet_assets, ACTIVE_ASSETS_DEADLINE,
};
use crate::store::db::Federation;
use crate::store::rows::{federation_filter, federation_id_from_db};
use crate::util::query_value;

#[cfg(test)]
mod tests;

const CUSTODY_SAMPLE_INTERVAL: Duration = Duration::from_secs(60 * 60);
pub(super) const CUSTODY_HISTORY_DAYS: i32 = 90;
/// Rollbacks below zero kept for the log; the rest are only counted
const MAX_INCONSISTENT_EXAMPLES: usize = 8;

/// A federation's net wallet flow on one UTC day
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(crate) struct DailyFlow {
    pub(crate) delta: i64,
    /// Some amounts are not resolved yet, so `delta` is incomplete
    pub(crate) unresolved: bool,
}

#[derive(Debug, Default)]
pub(crate) struct CustodySource {
    /// Read from the same ledger snapshot as `flows`; `None` when no such
    /// balance exists or the ledger has an unresolved amount at any time, so
    /// the federation's past balance is unknown
    pub(crate) balance: Option<Amount>,
    pub(crate) expiry: Option<u64>,
    pub(crate) flows: BTreeMap<NaiveDate, DailyFlow>,
    pub(crate) active_days: BTreeSet<NaiveDate>,
    /// Days in `active_days` with evidence that ingestion reached `day + 1`
    pub(crate) covered_days: BTreeSet<NaiveDate>,
    /// End-of-day balances of the modules polled live, added to the ledger's:
    /// `None` without such a module, and a day left out is unknown
    pub(crate) polled: Option<BTreeMap<NaiveDate, Amount>>,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct DayCoverage {
    pub(crate) active: BTreeSet<NaiveDate>,
    pub(crate) covered: BTreeSet<NaiveDate>,
}

/// A rollback that went below zero: that federation counts as unknown
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Inconsistent {
    pub(crate) source: usize,
    pub(crate) day: NaiveDate,
    pub(crate) msats: i128,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Estimates {
    pub(crate) days: Vec<(NaiveDate, ActiveAssets)>,
    pub(crate) inconsistent: usize,
    pub(crate) examples: Vec<Inconsistent>,
}

/// Ledger balances less later net flows, plus what polled modules held that
/// day, over each day's active federations. A federation is unknown on every
/// day when it has no ledger balance or any flow has an unresolved amount: the
/// balance omits that amount too.
pub(crate) fn estimate(
    sources: &[CustodySource],
    days: RangeInclusive<NaiveDate>,
) -> anyhow::Result<Estimates> {
    let (first, last) = (*days.start(), *days.end());
    let anchors = sources
        .iter()
        .map(|source| {
            source
                .balance
                .filter(|_| !source.flows.values().any(|flow| flow.unresolved))
        })
        .collect::<Vec<_>>();
    let mut later = sources
        .iter()
        .map(|source| {
            source
                .flows
                .range((Bound::Excluded(last), Bound::Unbounded))
                .map(|(_, flow)| i128::from(flow.delta))
                .sum::<i128>()
        })
        .collect::<Vec<_>>();
    let mut estimates = Estimates::default();
    let mut day = last;
    while day >= first {
        let end = day_end(day)?;
        let mut federations = Vec::with_capacity(sources.len());
        for (index, ((source, anchor), later)) in
            sources.iter().zip(&anchors).zip(&later).enumerate()
        {
            let health = if source.active_days.contains(&day) {
                FederationHealth::Online
            } else {
                FederationHealth::Offline
            };
            let group = list::group_for(source.expiry, health, None, end);
            let balance = match anchor.filter(|_| source.covered_days.contains(&day)) {
                Some(now) => {
                    let msats = i128::from(now.msats) - later;
                    let balance = u64::try_from(msats).ok().map(Amount::from_msats);
                    if balance.is_none() && group == list::FederationGroup::Active {
                        estimates.inconsistent += 1;
                        if estimates.examples.len() < MAX_INCONSISTENT_EXAMPLES {
                            estimates.examples.push(Inconsistent {
                                source: index,
                                day,
                                msats,
                            });
                        }
                    }
                    match &source.polled {
                        None => balance,
                        Some(polled) => match balance.zip(polled.get(&day)) {
                            Some((ledger, polled)) => Some(
                                ledger
                                    .checked_add(*polled)
                                    .context("Custody estimate overflow")?,
                            ),
                            None => None,
                        },
                    }
                }
                None => None,
            };
            federations.push((group, balance));
        }
        let assets = list::active_assets(federations)?;
        if assets.reporting > 0 {
            estimates.days.push((day, assets));
        }
        for (source, later) in sources.iter().zip(later.iter_mut()) {
            *later += source
                .flows
                .get(&day)
                .map_or(0, |flow| i128::from(flow.delta));
        }
        let Some(previous) = day.pred_opt() else {
            break;
        };
        day = previous;
    }
    estimates.days.reverse();
    Ok(estimates)
}

fn day_end(day: NaiveDate) -> anyhow::Result<u64> {
    let next = day.succ_opt().context("Custody day out of range")?;
    u64::try_from(next.and_time(chrono::NaiveTime::MIN).and_utc().timestamp())
        .context("Custody day before 1970")
}

/// Net msat wallet inputs added less outputs removed, by federation and day
pub(crate) async fn daily_flows(
    client: &impl GenericClient,
    from: NaiveDate,
) -> anyhow::Result<HashMap<FederationId, BTreeMap<NaiveDate, DailyFlow>>> {
    let mut flows: HashMap<FederationId, BTreeMap<NaiveDate, DailyFlow>> = HashMap::new();
    for row in client
        .query(
            "SELECT f.federation_id, st.estimated_session_timestamp::date,
                    COALESCE(SUM(flow.delta), 0)::bigint, BOOL_OR(flow.delta IS NULL)
             FROM federations f
             CROSS JOIN LATERAL (
                 SELECT t.session_index, ti.amount_msat AS delta
                 FROM transaction_inputs ti
                 JOIN transactions t ON t.federation_id = ti.federation_id AND t.txid = ti.txid
                 WHERE ti.federation_id = f.federation_id AND ti.kind = 'wallet'
                 UNION ALL
                 SELECT t.session_index, -t_o.amount_msat
                 FROM transaction_outputs t_o
                 JOIN transactions t ON t.federation_id = t_o.federation_id AND t.txid = t_o.txid
                 WHERE t_o.federation_id = f.federation_id AND t_o.kind = 'wallet'
             ) flow
             JOIN session_times st
               ON st.federation_id = f.federation_id AND st.session_index = flow.session_index
             WHERE st.estimated_session_timestamp >= $1::date
             GROUP BY 1, 2",
            &[&from],
        )
        .await?
    {
        flows
            .entry(federation_id_from_db(&row.get::<_, Vec<u8>>(0))?)
            .or_default()
            .insert(
                row.get(1),
                DailyFlow {
                    delta: row.get(2),
                    unresolved: row.get(3),
                },
            );
    }
    Ok(flows)
}

/// Consensus-safe guardian `session_count` from answering peers: ignores up to
/// `max_faulty` outliers, or returns `None` without a quorum of answers.
pub(crate) fn guardian_session_reference(num_guardians: usize, reported: &[u64]) -> Option<u64> {
    let threshold = NumPeers::from(num_guardians).threshold();
    if num_guardians == 0 || reported.len() < threshold {
        return None;
    }
    let max_faulty = num_guardians.saturating_sub(1) / 3;
    let mut counts = reported.to_vec();
    counts.sort_unstable_by(|a, b| b.cmp(a));
    counts.get(max_faulty).copied()
}

/// Contiguous stored session count per federation, or `None` when a gap exists
pub(crate) async fn session_ingestion(
    client: &impl GenericClient,
    only: Option<FederationId>,
) -> anyhow::Result<HashMap<FederationId, Option<u64>>> {
    let mut ingestion = HashMap::new();
    for row in client
        .query(
            "SELECT f.federation_id,
                    CASE WHEN COALESCE(fsc.session_count, 0)
                              = COALESCE((SELECT MAX(s.session_index)::bigint + 1
                                          FROM sessions s
                                          WHERE s.federation_id = f.federation_id), 0)
                         THEN COALESCE(fsc.session_count, 0)
                    END
             FROM federations f
             LEFT JOIN federation_session_counts fsc USING (federation_id)
             WHERE $1::bytea IS NULL OR f.federation_id = $1",
            &[&federation_filter(only)],
        )
        .await?
    {
        let id = federation_id_from_db(&row.get::<_, Vec<u8>>(0))?;
        let contiguous = row
            .get::<_, Option<i64>>(1)
            .and_then(|count| u64::try_from(count).ok());
        ingestion.insert(id, contiguous);
    }
    Ok(ingestion)
}

/// Guardian-reported session count per federation from each guardian's latest
/// answer: within `lookback_minutes` if given, else from the last hour it
/// answered; absent without a quorum
pub(crate) async fn guardian_sessions(
    client: &impl GenericClient,
    federations: &[Federation],
    lookback_minutes: Option<i32>,
) -> anyhow::Result<HashMap<FederationId, u64>> {
    let mut fed_bytes = Vec::new();
    let mut peer_ids = Vec::new();
    for federation in federations {
        let bytes = federation.federation_id.consensus_encode_to_vec();
        for &peer_id in federation.config.global.api_endpoints.keys() {
            fed_bytes.push(bytes.clone());
            peer_ids.push(i32::try_from(peer_id.to_usize())?);
        }
    }
    if fed_bytes.is_empty() {
        return Ok(HashMap::new());
    }
    let rows = match lookback_minutes {
        Some(minutes) => {
            client
                .query(
                    "SELECT target.federation_id,
                            (SELECT LEAST(GREATEST((h.status -> 'federation' ->> 'session_count')::numeric, 0),
                                          4294967295)::bigint
                             FROM guardian_health h
                             WHERE h.federation_id = target.federation_id
                               AND h.guardian_id = target.guardian_id
                               AND h.time >= (now() AT TIME ZONE 'UTC') - make_interval(mins => $3)
                               AND h.status -> 'federation' ->> 'session_count' IS NOT NULL
                             ORDER BY h.time DESC
                             LIMIT 1)
                     FROM UNNEST($1::bytea[], $2::integer[]) AS target(federation_id, guardian_id)",
                    &[&fed_bytes, &peer_ids, &minutes],
                )
                .await?
        }
        None => {
            client
                .query(
                    "SELECT target.federation_id,
                            (SELECT LEAST(GREATEST((h.status -> 'federation' ->> 'session_count')::numeric, 0),
                                          4294967295)::bigint
                             FROM guardian_health h
                             WHERE h.federation_id = target.federation_id
                               AND h.guardian_id = target.guardian_id
                               AND h.time >= answered.hour
                               AND h.time < answered.hour + interval '1 hour'
                               AND h.status -> 'federation' ->> 'session_count' IS NOT NULL
                             ORDER BY h.time DESC
                             LIMIT 1)
                     FROM UNNEST($1::bytea[], $2::integer[]) AS target(federation_id, guardian_id)
                     CROSS JOIN LATERAL (
                         SELECT hh.hour FROM guardian_health_hourly hh
                         WHERE hh.federation_id = target.federation_id
                           AND hh.guardian_id = target.guardian_id
                           AND hh.online_samples > 0
                         ORDER BY hh.hour DESC
                         LIMIT 1
                     ) answered",
                    &[&fed_bytes, &peer_ids],
                )
                .await?
        }
    };
    let mut reported: HashMap<FederationId, Vec<u64>> = HashMap::new();
    for row in rows {
        if let Some(count) = row
            .get::<_, Option<i64>>(1)
            .and_then(|v| u64::try_from(v).ok())
        {
            let id = federation_id_from_db(&row.get::<_, Vec<u8>>(0))?;
            reported.entry(id).or_default().push(count);
        }
    }
    Ok(federations
        .iter()
        .filter_map(|federation| {
            let counts = reported.get(&federation.federation_id)?;
            let reference =
                guardian_session_reference(federation.config.global.api_endpoints.len(), counts)?;
            Some((federation.federation_id, reference))
        })
        .collect())
}

/// The UTC days in `from..=to` on which each federation closed a session, and
/// those among them with evidence that ingestion reached `day + 1` (00:00 UTC):
/// a later dated session, or a quorum of each guardian's first report from a
/// health round that started after that cutoff
pub(crate) async fn session_coverage(
    client: &impl GenericClient,
    federations: &[Federation],
    from: NaiveDate,
    to: NaiveDate,
) -> anyhow::Result<HashMap<FederationId, DayCoverage>> {
    let mut coverage: HashMap<FederationId, DayCoverage> = HashMap::new();
    if from > to || federations.is_empty() {
        return Ok(coverage);
    }

    for row in client
        .query(
            "SELECT f.federation_id, days.day
             FROM federations f
             CROSS JOIN (SELECT $1::date + n AS day FROM generate_series(0, $2::date - $1::date) AS n) days
             WHERE EXISTS (
                 SELECT 1 FROM session_times st
                 WHERE st.federation_id = f.federation_id
                   AND st.estimated_session_timestamp >= days.day
                   AND st.estimated_session_timestamp < days.day + 1
             )",
            &[&from, &to],
        )
        .await?
    {
        let id = federation_id_from_db(&row.get::<_, Vec<u8>>(0))?;
        coverage.entry(id).or_default().active.insert(row.get(1));
    }

    let ingestion = session_ingestion(client, None).await?;
    let mut max_timestamps: HashMap<FederationId, NaiveDateTime> = HashMap::new();
    for row in client
        .query(
            "SELECT f.federation_id,
                    (SELECT st.estimated_session_timestamp
                     FROM session_times st
                     WHERE st.federation_id = f.federation_id
                       AND st.estimated_session_timestamp IS NOT NULL
                     ORDER BY st.estimated_session_timestamp DESC
                     LIMIT 1)
             FROM federations f",
            &[],
        )
        .await?
    {
        if let Some(ts) = row.get::<_, Option<NaiveDateTime>>(1) {
            max_timestamps.insert(federation_id_from_db(&row.get::<_, Vec<u8>>(0))?, ts);
        }
    }

    let mut pending_check: Vec<(&Federation, NaiveDate, u64)> = Vec::new();
    for federation in federations {
        let id = federation.federation_id;
        let Some(entry) = coverage.get_mut(&id) else {
            continue;
        };
        let Some(ingested) = ingestion.get(&id).copied().flatten() else {
            continue;
        };
        let Some(max_ts) = max_timestamps.get(&id).copied() else {
            continue;
        };
        let max_day = max_ts.date();
        for &day in &entry.active {
            if day < max_day {
                entry.covered.insert(day);
            } else if day == max_day {
                pending_check.push((federation, day, ingested));
            }
        }
    }

    if pending_check.is_empty() {
        return Ok(coverage);
    }

    let mut fed_bytes = Vec::new();
    let mut peer_ids = Vec::new();
    let mut cutoffs = Vec::new();
    for &(federation, day, _) in &pending_check {
        let cutoff = day.succ_opt().context("Custody day out of range")?;
        let bytes = federation.federation_id.consensus_encode_to_vec();
        for &peer_id in federation.config.global.api_endpoints.keys() {
            fed_bytes.push(bytes.clone());
            peer_ids.push(i32::try_from(peer_id.to_usize())?);
            cutoffs.push(cutoff);
        }
    }
    let round = MAX_HEALTH_ROUND.as_secs_f64();
    let mut after_cutoff: HashMap<FederationId, Vec<u64>> = HashMap::new();
    for row in client
        .query(
            "SELECT target.federation_id,
                    (SELECT LEAST(GREATEST((h.status -> 'federation' ->> 'session_count')::numeric, 0),
                                  4294967295)::bigint
                     FROM guardian_health h
                     WHERE h.federation_id = target.federation_id
                       AND h.guardian_id = target.guardian_id
                       AND h.time >= target.cutoff + make_interval(secs => $4)
                       AND h.status -> 'federation' ->> 'session_count' IS NOT NULL
                     ORDER BY h.time ASC
                     LIMIT 1)
             FROM UNNEST($1::bytea[], $2::integer[], $3::date[])
                 AS target(federation_id, guardian_id, cutoff)",
            &[&fed_bytes, &peer_ids, &cutoffs, &round],
        )
        .await?
    {
        if let Some(count) = row
            .get::<_, Option<i64>>(1)
            .and_then(|v| u64::try_from(v).ok())
        {
            let id = federation_id_from_db(&row.get::<_, Vec<u8>>(0))?;
            after_cutoff.entry(id).or_default().push(count);
        }
    }

    for (federation, day, ingested) in pending_check {
        let id = federation.federation_id;
        let num_guardians = federation.config.global.api_endpoints.len();
        if after_cutoff
            .get(&id)
            .and_then(|counts| guardian_session_reference(num_guardians, counts))
            .is_some_and(|reported| ingested >= reported)
        {
            coverage.entry(id).or_default().covered.insert(day);
        }
    }

    Ok(coverage)
}

/// Replaces the estimated days in `days`; recorded samples are never touched
pub(crate) async fn store(
    transaction: &deadpool_postgres::Transaction<'_>,
    days: RangeInclusive<NaiveDate>,
    estimates: &[(NaiveDate, ActiveAssets)],
) -> anyhow::Result<()> {
    let estimated_days = estimates.iter().map(|(day, _)| *day).collect::<Vec<_>>();
    let column = |value: fn(&ActiveAssets) -> u64| {
        estimates
            .iter()
            .map(|(_, assets)| i64::try_from(value(assets)).context("Custody estimate overflow"))
            .collect::<anyhow::Result<Vec<_>>>()
    };
    let held = column(|assets| assets.held.msats)?;
    let reporting = column(|assets| assets.reporting)?;
    let unknown = column(|assets| assets.unknown)?;
    transaction
        .execute(
            "DELETE FROM observer_daily_custody
             WHERE estimated AND day BETWEEN $1 AND $2 AND NOT (day = ANY($3))",
            &[days.start(), days.end(), &estimated_days],
        )
        .await?;
    transaction
        .execute(
            "INSERT INTO observer_daily_custody
                 (day, observed_at, assets_msat, reporting, unknown, estimated)
             SELECT day, $5, assets, reporting, unknown, true
             FROM UNNEST($1::date[], $2::bigint[], $3::bigint[], $4::bigint[])
                 AS estimate(day, assets, reporting, unknown)
             ON CONFLICT (day) DO UPDATE SET observed_at = EXCLUDED.observed_at,
                 assets_msat = EXCLUDED.assets_msat, reporting = EXCLUDED.reporting,
                 unknown = EXCLUDED.unknown, observed_federations = NULL
             WHERE observer_daily_custody.estimated
               AND (observer_daily_custody.assets_msat, observer_daily_custody.reporting,
                    observer_daily_custody.unknown)
                   IS DISTINCT FROM (EXCLUDED.assets_msat, EXCLUDED.reporting, EXCLUDED.unknown)",
            &[&estimated_days, &held, &reporting, &unknown, &Utc::now()],
        )
        .await?;
    Ok(())
}

impl FederationObserver {
    pub(super) async fn sample_custody(self) -> anyhow::Result<()> {
        loop {
            let health = self.get_guardian_health_summary(None).await?;
            self.record_custody_sample(&health).await?;
            sleep(CUSTODY_SAMPLE_INTERVAL).await;
        }
    }

    /// Stores the sample under its balance snapshot's UTC day unless no active
    /// federation reported a balance; returns the snapshot time
    pub(super) async fn record_custody_sample(
        &self,
        health: &BTreeMap<FederationId, FederationHealth>,
    ) -> anyhow::Result<chrono::DateTime<Utc>> {
        let (assets, observed_at) =
            tokio::time::timeout(ACTIVE_ASSETS_DEADLINE, self.active_assets_at(health))
                .await
                .context("Custody sample timed out")??;
        if assets.reporting == 0 {
            return Ok(observed_at);
        }
        self.connection()
            .await?
            .execute(
                "INSERT INTO observer_daily_custody
                     (day, observed_at, assets_msat, reporting, unknown, observed_federations)
                 VALUES ($1, $2, $3, $4, $5, (SELECT count(*) FROM federations))
                 ON CONFLICT (day) DO UPDATE SET observed_at = EXCLUDED.observed_at,
                     assets_msat = EXCLUDED.assets_msat, reporting = EXCLUDED.reporting,
                     unknown = EXCLUDED.unknown, observed_federations = EXCLUDED.observed_federations,
                     estimated = false
                 WHERE observer_daily_custody.estimated
                    OR observer_daily_custody.observed_at < EXCLUDED.observed_at",
                &[
                    &observed_at.date_naive(),
                    &observed_at,
                    &i64::try_from(assets.held.msats)?,
                    &i64::try_from(assets.reporting)?,
                    &i64::try_from(assets.unknown)?,
                ],
            )
            .await?;
        Ok(observed_at)
    }

    pub(super) async fn estimate_custody_history(self) -> anyhow::Result<()> {
        loop {
            self.estimate_custody(Utc::now().date_naive()).await?;
            sleep(CUSTODY_SAMPLE_INTERVAL).await;
        }
    }

    /// Rebuilds unsampled past days in the window from today's balances
    pub(super) async fn estimate_custody(&self, today: NaiveDate) -> anyhow::Result<()> {
        let last = today.pred_opt().context("Custody day out of range")?;
        let first = today
            .checked_sub_days(Days::new(u64::try_from(CUSTODY_HISTORY_DAYS)?))
            .context("Custody day out of range")?;

        let mut connection = self.connection().await?;
        let transaction = connection
            .build_transaction()
            .isolation_level(IsolationLevel::RepeatableRead)
            .read_only(true)
            .start()
            .await?;
        let pending = query_value::<bool>(
            &transaction,
            "SELECT EXISTS (SELECT 1 FROM session_time_repairs
                            WHERE block_height = -1 OR attempted_at IS NOT NULL)",
            &[],
        )
        .await?;
        if pending {
            info!("Session times are being rebuilt; custody estimates wait for the next run");
            return Ok(());
        }
        let federations = query_federations(&transaction, None).await?;
        let mut metas = query_meta_observations(&transaction, None).await?;
        let legacy = wallet_assets(&transaction, None).await?;
        let mut flows = daily_flows(&transaction, first).await?;
        let mut coverage = session_coverage(&transaction, &federations, first, last).await?;
        let mut polled = HashMap::new();
        for module in self
            .modules()
            .modules()
            .filter(|module| module.reports_assets())
        {
            polled.insert(
                module.kind().to_string(),
                module
                    .daily_balances(&transaction, &federations, first, last)
                    .await?,
            );
        }
        transaction.commit().await?;

        let sources = federations
            .iter()
            .map(|federation| {
                let id = federation.federation_id;
                let day_coverage = coverage.remove(&id).unwrap_or_default();
                CustodySource {
                    balance: legacy.get(&id).copied().unwrap_or(Some(Amount::ZERO)),
                    polled: self.polled_balances(federation, &polled),
                    expiry: expiry_timestamp(metas.remove(&id).as_ref(), federation),
                    flows: flows.remove(&id).unwrap_or_default(),
                    active_days: day_coverage.active,
                    covered_days: day_coverage.covered,
                }
            })
            .collect::<Vec<_>>();
        let estimates = estimate(&sources, first..=last)?;
        if estimates.inconsistent > 0 {
            let examples = estimates
                .examples
                .iter()
                .map(|example| {
                    format!(
                        "{} on {}: {} msat",
                        federations[example.source].federation_id, example.day, example.msats
                    )
                })
                .collect::<Vec<_>>();
            warn!(
                count = estimates.inconsistent,
                ?examples,
                "Custody rollback went below zero; those federations count as unknown on those days"
            );
        }
        let transaction = connection.transaction().await?;
        store(&transaction, first..=last, &estimates.days).await?;
        transaction.commit().await?;
        debug!(days = estimates.days.len(), "Estimated custody history");
        Ok(())
    }

    /// What the federation's live-polled modules held at the end of each day:
    /// `None` without such a module, and only the days every one of them can
    /// show, so a module missing from this build leaves every day unknown
    pub(super) fn polled_balances(
        &self,
        federation: &Federation,
        histories: &HashMap<String, HashMap<FederationId, BTreeMap<NaiveDate, Amount>>>,
    ) -> Option<BTreeMap<NaiveDate, Amount>> {
        let mut kinds = self.polled_custody_kinds(federation).into_iter();
        let history = |kind: String| {
            histories
                .get(&kind)
                .and_then(|federations| federations.get(&federation.federation_id))
                .cloned()
                .unwrap_or_default()
        };
        let mut total = history(kinds.next()?);
        for kind in kinds {
            let other = history(kind);
            total = total
                .into_iter()
                .filter_map(|(day, amount)| Some((day, amount.checked_add(*other.get(&day)?)?)))
                .collect();
        }
        Some(total)
    }
}
