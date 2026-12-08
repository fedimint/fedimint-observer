use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::ops::{Bound, RangeInclusive};

use anyhow::Context;
use chrono::{NaiveDate, Utc};
use deadpool_postgres::GenericClient;
use fedimint_core::config::FederationId;
use fedimint_core::Amount;
use fmo_api_types::FederationHealth;

use super::list::{self, ActiveAssets};
use super::observer::federation_id_from_db;

#[cfg(test)]
mod tests;

#[derive(Debug, Default)]
pub(crate) struct CustodySource {
    pub(crate) balance: Option<Amount>,
    pub(crate) expiry: Option<u64>,
    pub(crate) flows: BTreeMap<NaiveDate, i64>,
    pub(crate) active_days: BTreeSet<NaiveDate>,
}

/// Today's balances less later net flows, over each day's active federations
pub(crate) fn estimate(
    sources: &[CustodySource],
    days: RangeInclusive<NaiveDate>,
) -> anyhow::Result<Vec<(NaiveDate, ActiveAssets)>> {
    let (first, last) = (*days.start(), *days.end());
    let mut later = sources
        .iter()
        .map(|source| {
            source
                .flows
                .range((Bound::Excluded(last), Bound::Unbounded))
                .map(|(_, delta)| i128::from(*delta))
                .sum::<i128>()
        })
        .collect::<Vec<_>>();
    let mut estimates = Vec::new();
    let mut day = last;
    while day >= first {
        let end = day_end(day)?;
        let federations = sources.iter().zip(&later).map(|(source, later)| {
            let health = if source.active_days.contains(&day) {
                FederationHealth::Online
            } else {
                FederationHealth::Offline
            };
            let balance = source
                .balance
                .and_then(|now| u64::try_from(i128::from(now.msats) - later).ok())
                .map(Amount::from_msats);
            (list::group_for(source.expiry, health, end), balance)
        });
        let assets = list::active_assets(federations)?;
        if assets.reporting > 0 {
            estimates.push((day, assets));
        }
        for (source, later) in sources.iter().zip(later.iter_mut()) {
            *later += i128::from(source.flows.get(&day).copied().unwrap_or_default());
        }
        let Some(previous) = day.pred_opt() else {
            break;
        };
        day = previous;
    }
    estimates.reverse();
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
    kinds: &[String],
) -> anyhow::Result<HashMap<FederationId, BTreeMap<NaiveDate, i64>>> {
    let mut flows: HashMap<FederationId, BTreeMap<NaiveDate, i64>> = HashMap::new();
    for row in client
        .query(
            "SELECT f.federation_id, st.estimated_session_timestamp::date, SUM(flow.delta)::bigint
             FROM federations f
             CROSS JOIN LATERAL (
                 SELECT t.session_index, COALESCE(ti.amount_msat, 0) AS delta
                 FROM transaction_inputs ti
                 JOIN transactions t ON t.federation_id = ti.federation_id AND t.txid = ti.txid
                 WHERE ti.federation_id = f.federation_id AND ti.kind = ANY($2)
                 UNION ALL
                 SELECT t.session_index, -COALESCE(t_o.amount_msat, 0)
                 FROM transaction_outputs t_o
                 JOIN transactions t ON t.federation_id = t_o.federation_id AND t.txid = t_o.txid
                 WHERE t_o.federation_id = f.federation_id AND t_o.kind = ANY($2)
             ) flow
             JOIN session_times st
               ON st.federation_id = f.federation_id AND st.session_index = flow.session_index
             WHERE st.estimated_session_timestamp >= $1::date
             GROUP BY 1, 2",
            &[&from, &kinds],
        )
        .await?
    {
        flows
            .entry(federation_id_from_db(&row.get::<_, Vec<u8>>(0))?)
            .or_default()
            .insert(row.get(1), row.get(2));
    }
    Ok(flows)
}

/// The UTC days in `from..=to` on which each federation closed a session
pub(crate) async fn session_days(
    client: &impl GenericClient,
    from: NaiveDate,
    to: NaiveDate,
) -> anyhow::Result<HashMap<FederationId, BTreeSet<NaiveDate>>> {
    let mut days: HashMap<FederationId, BTreeSet<NaiveDate>> = HashMap::new();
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
        days.entry(federation_id_from_db(&row.get::<_, Vec<u8>>(0))?)
            .or_default()
            .insert(row.get(1));
    }
    Ok(days)
}

/// Replaces the estimated days in `days`; recorded samples are never touched
pub(crate) async fn store(
    transaction: &impl GenericClient,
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
