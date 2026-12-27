//! Read queries of the federations list, assets, totals and link previews.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::time::Duration;

use anyhow::Context;
use chrono::{Datelike, Months, NaiveDate, Utc};
use deadpool_postgres::{GenericClient, Transaction};
use fedimint_core::config::FederationId;
use fedimint_core::encoding::Encodable;
use fedimint_core::invite_code::InviteCode;
use fedimint_core::Amount;
use fmo_api_types::{
    CustodySnapshot, FederationActivity, FederationHealth, FederationRating, FederationSummary,
    FedimintTotals,
};
use postgres_from_row::FromRow;
use tokio_postgres::IsolationLevel;
use tracing::{debug, warn};

use crate::config::meta::{MetaFields, MetaFieldsExt};
use crate::federation::custody::CUSTODY_HISTORY_DAYS;
use crate::federation::observer::{not_observed, query_federations, FederationObserver};
use crate::federation::{custody, list};
use crate::store::db::Federation;
use crate::store::rows::{federation_filter, federation_id_from_db};
use crate::util::{query, query_one, query_value};

pub(super) const ACTIVE_ASSETS_DEADLINE: Duration = Duration::from_secs(5);
/// Custody modules polled live rather than kept in the ledger, listed so a
/// build without their module still counts their balance as unknown
const POLLED_CUSTODY_KINDS: &[&str] = &["walletv2"];
/// Federations with a negative ledger balance named in one warning
const MAX_INVALID_LEDGER_EXAMPLES: usize = 8;
const COMPARISON_DAYS: i32 = 14;
const RECENT_MONTHS: i32 = 12;
const LIVE_GUARDIAN_LOOKBACK_MINUTES: i32 = 5;
/// Sessions a live balance may trail the guardians by while one is stored
const LIVE_SESSION_LAG: u64 = 1;
const NO_ACTIVITY: FederationActivity = FederationActivity {
    num_transactions: 0,
    amount_transferred: Amount::ZERO,
};

impl FederationObserver {
    async fn meta_observations(
        &self,
        only: Option<FederationId>,
    ) -> anyhow::Result<HashMap<FederationId, MetaFields>> {
        query_meta_observations(&self.connection().await?, only).await
    }

    pub async fn list_federation_summaries(&self) -> anyhow::Result<Vec<FederationSummary>> {
        self.federation_summaries(None).await
    }

    /// One federation's summary with its config outline, reading only that
    /// federation's rows
    pub(crate) async fn federation_summary(
        &self,
        federation_id: FederationId,
    ) -> anyhow::Result<Option<FederationSummary>> {
        Ok(self
            .federation_summaries(Some(federation_id))
            .await?
            .into_iter()
            .find(|summary| summary.id == federation_id))
    }

    /// Every federation's summary, or with `only` just that federation's,
    /// which then also carries its config outline
    async fn federation_summaries(
        &self,
        only: Option<FederationId>,
    ) -> anyhow::Result<Vec<FederationSummary>> {
        let now = list::unix_now();
        let asset_snapshot = async {
            let mut connection = self.connection().await?;
            let transaction = connection
                .build_transaction()
                .isolation_level(IsolationLevel::RepeatableRead)
                .read_only(true)
                .start()
                .await?;
            let federations = query_federations(&transaction, only).await?;
            let health =
                crate::federation::guardians::guardian_health_summary(&transaction, only).await?;
            let metas = query_meta_observations(&transaction, only).await?;
            let silent = silent_offline(
                &transaction,
                &federations,
                &health,
                &metas,
                now,
                list::SILENCE_LOOKBACK,
            )
            .await?;
            let assets =
                covered_wallet_assets(&transaction, &federations, only, Some(&health)).await?;
            let snapshots = query_asset_snapshots(&transaction, only).await?;
            transaction.commit().await?;
            anyhow::Ok((federations, health, silent, assets, snapshots, metas))
        };
        let (
            (federations, federation_health, silent, assets, snapshots, mut metas),
            mut activity,
            mut ratings,
        ) = tokio::try_join!(
            asset_snapshot,
            self.federations_activity(7, only),
            self.federation_ratings(only),
        )?;

        let mut summaries = federations
            .into_iter()
            .map(|federation| {
                let meta = metas.remove(&federation.federation_id);
                let name = meta_field(meta.as_ref(), &federation, "federation_name");
                let expiry_timestamp = expiry_timestamp(meta.as_ref(), &federation);
                let successor = meta_field(meta.as_ref(), &federation, "federation_successor");
                (federation, name, expiry_timestamp, successor)
            })
            .map(|(federation, name, expiry_timestamp, successor)| {
                let federation_id = federation.federation_id;
                let (first_peer_id, first_peer_url) = federation
                    .config
                    .global
                    .api_endpoints
                    .first_key_value()
                    .context("Federation config has no guardians")?;
                let invite = InviteCode::new(
                    first_peer_url.url.clone(),
                    *first_peer_id,
                    federation_id,
                    None,
                )
                .to_string();
                let (module_kinds, network) = if only.is_some() {
                    self.summary_outline(&federation)
                } else {
                    (None, None)
                };
                let health = federation_health
                    .get(&federation_id)
                    .copied()
                    .unwrap_or(FederationHealth::Offline);
                Ok(FederationSummary {
                    id: federation_id,
                    name,
                    last_7d_activity: activity
                        .remove(&federation_id)
                        .unwrap_or_else(|| vec![NO_ACTIVITY; 7]),
                    deposits: self.combined_assets(&federation, &assets, &snapshots)?,
                    first_session_timestamp: None,
                    last_session_timestamp: None,
                    invite,
                    nostr_votes: ratings.remove(&federation_id).unwrap_or(FederationRating {
                        count: 0,
                        avg: None,
                    }),
                    health,
                    presumed_shut_down_since: list::presumed_shut_down_since(
                        expiry_timestamp,
                        health,
                        silent.get(&federation_id).copied(),
                        now,
                    ),
                    expiry_timestamp,
                    successor_id: successor
                        .as_deref()
                        .and_then(|successor| successor.trim().parse::<InviteCode>().ok())
                        .map(|invite| invite.federation_id())
                        .filter(|successor_id| *successor_id != federation_id),
                    successor,
                    successor_name: None,
                    module_kinds,
                    network,
                })
            })
            .collect::<anyhow::Result<Vec<FederationSummary>>>()?;

        let mut names: HashMap<FederationId, String> = summaries
            .iter()
            .filter_map(|summary| Some((summary.id, summary.name.clone()?)))
            .collect();
        if only.is_some() {
            let successors: Vec<FederationId> = summaries
                .iter()
                .filter_map(|summary| summary.successor_id)
                .collect();
            for successor_id in successors {
                if let Some(name) = self.federation_name(successor_id).await? {
                    names.insert(successor_id, name);
                }
            }
        }
        for summary in &mut summaries {
            summary.successor_name = summary.successor_id.and_then(|id| names.get(&id).cloned());
        }
        Ok(summaries)
    }

    async fn federation_name(&self, federation_id: FederationId) -> anyhow::Result<Option<String>> {
        let (federations, mut metas) = tokio::try_join!(
            self.federations(Some(federation_id)),
            self.meta_observations(Some(federation_id)),
        )?;
        Ok(federations.first().and_then(|federation| {
            meta_field(
                metas.remove(&federation_id).as_ref(),
                federation,
                "federation_name",
            )
        }))
    }

    fn summary_outline(
        &self,
        federation: &Federation,
    ) -> (Option<BTreeMap<u16, String>>, Option<String>) {
        let config = crate::util::config_to_json(federation.config.clone(), self.modules())
            .and_then(|config| Ok(serde_json::to_value(config)?));
        match config {
            Ok(config) => {
                let (module_kinds, network) = list::config_outline(&config);
                (Some(module_kinds), network)
            }
            Err(err) => {
                warn!(
                    federation_id = %federation.federation_id,
                    ?err,
                    "Could not outline the config of a summarized federation"
                );
                (None, None)
            }
        }
    }

    /// Adds first and last observed session timestamps to a bounded set of
    /// summaries. Callers select the page before asking for these ranges.
    pub(crate) async fn attach_session_ranges(
        &self,
        summaries: &mut [FederationSummary],
    ) -> anyhow::Result<()> {
        if summaries.is_empty() {
            return Ok(());
        }
        let federation_ids: Vec<Vec<u8>> = summaries
            .iter()
            .map(|summary| summary.id.consensus_encode_to_vec())
            .collect();
        let mut ranges =
            federation_session_ranges(&self.connection().await?, &federation_ids).await?;
        for summary in summaries {
            (
                summary.first_session_timestamp,
                summary.last_session_timestamp,
            ) = ranges.remove(&summary.id).unwrap_or((None, None));
        }
        Ok(())
    }

    /// Returns daily federation activity oldest first.
    pub(super) async fn federations_activity(
        &self,
        days: u32,
        only: Option<FederationId>,
    ) -> anyhow::Result<HashMap<FederationId, Vec<FederationActivity>>> {
        #[derive(Debug, FromRow)]
        struct ActivityRow {
            federation_id: Vec<u8>,
            day: NaiveDate,
            tx_count: i64,
            volume_msat: i64,
        }

        let today = chrono::Utc::now().date_naive();
        let rows = query::<ActivityRow>(
            &self.connection().await?,
            "SELECT federation_id, day, tx_count, volume_msat
             FROM federation_daily_activity
             WHERE day > $1 AND day <= $3 AND ($2::bytea IS NULL OR federation_id = $2)",
            &[
                &(today - chrono::Duration::days(days.into())),
                &federation_filter(only),
                &today,
            ],
        )
        .await?;

        let mut by_federation = HashMap::<FederationId, HashMap<NaiveDate, ActivityRow>>::new();
        for row in rows {
            by_federation
                .entry(federation_id_from_db(&row.federation_id)?)
                .or_default()
                .insert(row.day, row);
        }
        Ok(by_federation
            .into_iter()
            .map(|(federation_id, days_activity)| {
                let activity = last_n_day_iter(today, days)
                    .map(|day| {
                        days_activity
                            .get(&day)
                            .map_or(NO_ACTIVITY, |row| FederationActivity {
                                num_transactions: row.tx_count as u64,
                                amount_transferred: Amount::from_msats(row.volume_msat as u64),
                            })
                    })
                    .collect();
                (federation_id, activity)
            })
            .collect())
    }

    pub async fn get_federation_assets(
        &self,
        federation_id: FederationId,
    ) -> anyhow::Result<Option<Amount>> {
        let mut connection = self.connection().await?;
        let transaction = connection
            .build_transaction()
            .isolation_level(IsolationLevel::RepeatableRead)
            .read_only(true)
            .start()
            .await?;
        let federations = query_federations(&transaction, Some(federation_id)).await?;
        let federation = federations
            .into_iter()
            .next()
            .ok_or_else(|| not_observed(federation_id))?;
        let health = crate::federation::guardians::guardian_health_summary(
            &transaction,
            Some(federation_id),
        )
        .await?;
        let legacy = covered_wallet_assets(
            &transaction,
            std::slice::from_ref(&federation),
            Some(federation_id),
            Some(&health),
        )
        .await?;
        let snapshots = query_asset_snapshots(&transaction, Some(federation_id)).await?;
        transaction.commit().await?;
        self.combined_assets(&federation, &legacy, &snapshots)
    }

    pub(super) fn combined_assets(
        &self,
        federation: &Federation,
        legacy: &HashMap<FederationId, Option<Amount>>,
        snapshots: &HashMap<(FederationId, String), Amount>,
    ) -> anyhow::Result<Option<Amount>> {
        let Some(mut total) = legacy.get(&federation.federation_id).copied().flatten() else {
            return Ok(None);
        };
        for kind in self.polled_custody_kinds(federation) {
            let Some(amount) = snapshots.get(&(federation.federation_id, format!("assets:{kind}")))
            else {
                return Ok(None);
            };
            total = total
                .checked_add(*amount)
                .context("Federation asset total overflow")?;
        }
        Ok(Some(total))
    }

    /// The federation's configured custody modules whose balance is polled
    /// live, whether or not this build registers them
    pub(super) fn polled_custody_kinds(&self, federation: &Federation) -> BTreeSet<String> {
        self.modules()
            .modules()
            .filter(|module| module.reports_assets())
            .map(|module| module.kind().to_string())
            .chain(POLLED_CUSTODY_KINDS.iter().map(|kind| (*kind).to_owned()))
            .filter(|kind| crate::util::module_instance_id(&federation.config, kind).is_some())
            .collect()
    }

    pub async fn totals(&self) -> anyhow::Result<FedimintTotals> {
        let health = self.get_guardian_health_summary(None).await?;
        self.totals_with(&health, self.active_assets(&health), ACTIVE_ASSETS_DEADLINE)
            .await
    }

    /// Only the counts, asset total and lifetime transactions needed by the
    /// home page's link preview
    pub(crate) async fn home_preview_data(
        &self,
    ) -> anyhow::Result<(crate::link_preview::HomePreviewData, Vec<FederationId>)> {
        #[derive(Debug, FromRow)]
        struct TotalsRow {
            tx_count: i64,
            tx_volume_msat: i64,
        }

        let now = list::unix_now();
        let mut connection = self.connection().await?;
        let tx = read_only_tx(&mut connection).await?;
        let health = crate::federation::guardians::guardian_health_summary(&tx, None).await?;
        let federations = query_federations(&tx, None).await?;
        let mut metas = query_meta_observations(&tx, None).await?;
        let silent =
            silent_offline(&tx, &federations, &health, &metas, now, Duration::ZERO).await?;
        let totals = query_one::<TotalsRow>(
            &tx,
            "SELECT COALESCE(sum(tx_count), 0)::bigint       AS tx_count,
                    COALESCE(sum(tx_volume_msat), 0)::bigint AS tx_volume_msat
             FROM federation_totals",
            &[],
        )
        .await?;

        let mut active = Vec::new();
        let (mut offline, mut shut_down) = (0_u64, 0_u64);
        let mut other_ids = Vec::new();
        for federation in federations {
            let (_, _, group) = classify_federation(
                &federation,
                metas.remove(&federation.federation_id).as_ref(),
                &health,
                &silent,
                now,
            );
            match group {
                list::FederationGroup::Active => active.push(federation),
                list::FederationGroup::Offline => {
                    other_ids.push(federation.federation_id);
                    offline += 1;
                }
                list::FederationGroup::ShutDown => {
                    other_ids.push(federation.federation_id);
                    shut_down += 1;
                }
            }
        }
        let observed_ids = active
            .iter()
            .map(|f| f.federation_id)
            .chain(other_ids)
            .collect();
        let active_count = active.len() as u64;
        let active_assets = if active.is_empty() {
            Some(list::ActiveAssets {
                held: Amount::ZERO,
                reporting: 0,
                unknown: 0,
            })
        } else {
            let legacy = covered_wallet_assets(&tx, &active, None, None).await?;
            let snapshots = query_asset_snapshots(&tx, None).await?;
            let rows = active
                .iter()
                .map(|f| {
                    Ok((
                        list::FederationGroup::Active,
                        self.combined_assets(f, &legacy, &snapshots)?,
                    ))
                })
                .collect::<anyhow::Result<Vec<_>>>()?;
            Some(list::active_assets(rows)?)
        };
        tx.commit().await?;

        Ok((
            crate::link_preview::HomePreviewData {
                observed_federations: active_count + offline + shut_down,
                active_federations: active_count,
                offline_federations: offline,
                shut_down_federations: shut_down,
                active_assets,
                tx_count: u64::try_from(totals.tx_count)
                    .context("Negative total transaction count")?,
                tx_volume: Amount::from_msats(
                    u64::try_from(totals.tx_volume_msat).context("Negative total volume")?,
                ),
            },
            observed_ids,
        ))
    }

    /// Only the metadata, status, balance and lifetime totals needed by a
    /// federation page's link preview
    pub(crate) async fn federation_preview_data(
        &self,
        federation_id: FederationId,
    ) -> anyhow::Result<Option<crate::link_preview::FederationPreviewData>> {
        let now = list::unix_now();
        let mut connection = self.connection().await?;
        let tx = read_only_tx(&mut connection).await?;
        let Some(federation) = query_federations(&tx, Some(federation_id))
            .await?
            .into_iter()
            .next()
        else {
            return Ok(None);
        };
        let health_map =
            crate::federation::guardians::guardian_health_summary(&tx, Some(federation_id)).await?;
        let mut metas = query_meta_observations(&tx, Some(federation_id)).await?;
        let silent = silent_offline(
            &tx,
            std::slice::from_ref(&federation),
            &health_map,
            &metas,
            now,
            Duration::ZERO,
        )
        .await?;
        let meta = metas.remove(&federation_id);
        let name = meta_field(meta.as_ref(), &federation, "federation_name");
        let (health, presumed_shut_down, group) =
            classify_federation(&federation, meta.as_ref(), &health_map, &silent, now);
        let shut_down = group == list::FederationGroup::ShutDown;
        let deposits = if shut_down {
            None
        } else {
            let legacy = covered_wallet_assets(
                &tx,
                std::slice::from_ref(&federation),
                Some(federation_id),
                Some(&health_map),
            )
            .await?;
            let snapshots = query_asset_snapshots(&tx, Some(federation_id)).await?;
            self.combined_assets(&federation, &legacy, &snapshots)?
        };
        let lifetime = crate::link_preview::lifetime_activity(&tx, federation_id).await?;
        tx.commit().await?;

        Ok(Some(crate::link_preview::FederationPreviewData {
            id: federation_id,
            name,
            health,
            shut_down,
            presumed_shut_down,
            guardians: federation.config.global.api_endpoints.len(),
            deposits,
            lifetime,
        }))
    }

    /// The counters, plus the asset sum if `assets` finishes within `deadline`
    pub(super) async fn totals_with(
        &self,
        health: &BTreeMap<FederationId, FederationHealth>,
        assets: impl std::future::Future<Output = anyhow::Result<list::ActiveAssets>>,
        deadline: Duration,
    ) -> anyhow::Result<FedimintTotals> {
        #[derive(Debug, FromRow)]
        struct FedimintTotalsResult {
            federations: i64,
            tx_count: i64,
            tx_volume: i64,
            activity_pending: bool,
        }

        #[derive(Debug, FromRow)]
        struct DailyActivity {
            tx_count: i64,
            volume_msat: i64,
        }

        #[derive(Debug, FromRow)]
        struct DailyCustody {
            day: NaiveDate,
            assets_msat: i64,
            reporting: i64,
            unknown: i64,
            observed_federations: Option<i64>,
            estimated: bool,
        }

        let offline_federations = health
            .values()
            .filter(|&health| *health == FederationHealth::Offline)
            .count() as u64;

        let today = Utc::now().date_naive();
        let mut connection = self.connection().await?;
        // One snapshot, so the counters and the daily and monthly buckets
        // agree.
        let transaction = connection
            .build_transaction()
            .isolation_level(IsolationLevel::RepeatableRead)
            .read_only(true)
            .start()
            .await?;
        let federations = query_federations(&transaction, None).await?;
        let mut metas = query_meta_observations(&transaction, None).await?;
        let now = list::unix_now();
        let silent = silent_offline(
            &transaction,
            &federations,
            health,
            &metas,
            now,
            Duration::ZERO,
        )
        .await?;
        let mut active_federations = 0_u64;
        let mut offline_group_federations = 0_u64;
        for federation in &federations {
            let expiry =
                expiry_timestamp(metas.remove(&federation.federation_id).as_ref(), federation);
            let fed_health = health
                .get(&federation.federation_id)
                .copied()
                .unwrap_or(FederationHealth::Offline);
            let presumed = list::presumed_shut_down_since(
                expiry,
                fed_health,
                silent.get(&federation.federation_id).copied(),
                now,
            );
            match list::group_for(expiry, fed_health, presumed, now) {
                list::FederationGroup::Active => active_federations += 1,
                list::FederationGroup::Offline => offline_group_federations += 1,
                list::FederationGroup::ShutDown => {}
            }
        }
        let totals = query_one::<FedimintTotalsResult>(
            &transaction,
            "
                SELECT (SELECT count(*) from federations)::bigint as federations,
                       COALESCE(sum(tx_count), 0)::bigint         as tx_count,
                       COALESCE(sum(tx_volume_msat), 0)::bigint   as tx_volume,
                       EXISTS (SELECT 1 FROM session_time_repairs
                               WHERE block_height = -1 OR attempted_at IS NOT NULL) AS activity_pending
                FROM federation_totals
            ",
            &[],
        )
        .await?;
        let recent = query::<DailyActivity>(
            &transaction,
            "WITH activity AS (
                SELECT day, SUM(tx_count)::bigint AS tx_count, SUM(volume_msat)::bigint AS volume_msat
                FROM federation_daily_activity
                WHERE day BETWEEN $1::date - $2::integer AND $1::date - 1
                GROUP BY day
             )
             SELECT COALESCE(tx_count, 0) AS tx_count, COALESCE(volume_msat, 0) AS volume_msat
             FROM generate_series(1, $2::integer) AS days(ago)
             LEFT JOIN activity ON day = $1::date - ago
             ORDER BY ago DESC",
            &[&today, &COMPARISON_DAYS],
        )
        .await?;
        let first_month = today
            .with_day(1)
            .and_then(|month| month.checked_sub_months(Months::new(RECENT_MONTHS.unsigned_abs())))
            .context("Twelve months before the current one are a valid date")?;
        let months = query::<DailyActivity>(
            &transaction,
            "WITH activity AS (
                SELECT date_trunc('month', day::timestamp)::date AS month,
                       SUM(tx_count)::bigint AS tx_count, SUM(volume_msat)::bigint AS volume_msat
                FROM federation_daily_activity
                WHERE day >= $1::date AND day < ($1::date + make_interval(months => $2::integer))::date
                GROUP BY 1
             )
             SELECT COALESCE(tx_count, 0) AS tx_count, COALESCE(volume_msat, 0) AS volume_msat
             FROM generate_series(0, $2::integer - 1) AS months(n)
             LEFT JOIN activity ON month = ($1::date + make_interval(months => n))::date
             ORDER BY n",
            &[&first_month, &RECENT_MONTHS],
        )
        .await?;
        let custody = query::<DailyCustody>(
            &transaction,
            "SELECT day, assets_msat, reporting, unknown, observed_federations, estimated FROM observer_daily_custody
             WHERE day >= $1::date - $2::integer AND day <= $1::date ORDER BY day",
            &[&today, &CUSTODY_HISTORY_DAYS],
        )
        .await?;
        transaction.commit().await?;
        drop(connection);

        let assets =
            list::available_assets(tokio::time::timeout(deadline, assets).await.unwrap_or_else(
                |_| {
                    Err(anyhow::anyhow!(
                        "Active asset total took longer than {deadline:?}"
                    ))
                },
            ));
        let activity = |row: DailyActivity| FederationActivity {
            num_transactions: row.tx_count as u64,
            amount_transferred: Amount::from_msats(row.volume_msat as u64),
        };

        Ok(FedimintTotals {
            federations: (totals.federations as u64).saturating_sub(offline_federations),
            observed_federations: Some(totals.federations as u64),
            active_federations: Some(active_federations),
            offline_federations: Some(offline_group_federations),
            tx_count: totals.tx_count as u64,
            tx_volume: Amount::from_msats(totals.tx_volume as u64),
            active_assets: assets.and_then(|assets| assets.known_held()),
            active_assets_unknown: assets.map(|assets| assets.unknown),
            active_assets_reporting: assets.map(|assets| assets.reporting),
            recent_activity: recent.into_iter().map(activity).collect(),
            activity_today: Some(today),
            recent_months: months.into_iter().map(activity).collect(),
            activity_pending: totals.activity_pending,
            custody_history: custody
                .into_iter()
                .map(|row| CustodySnapshot {
                    day: row.day,
                    assets: Amount::from_msats(row.assets_msat as u64),
                    reporting: row.reporting as u64,
                    unknown: row.unknown as u64,
                    observed_federations: row.observed_federations.map(|count| count as u64),
                    estimated: row.estimated,
                })
                .collect(),
        })
    }

    /// Asset-only read: the list's grouping without activity, ratings or
    /// invites
    pub(super) async fn active_assets(
        &self,
        health: &BTreeMap<FederationId, FederationHealth>,
    ) -> anyhow::Result<list::ActiveAssets> {
        Ok(self.active_assets_at(health).await?.0)
    }

    /// Active assets with their snapshot's time, taken by the first statement;
    /// expiry is judged at that time
    pub(super) async fn active_assets_at(
        &self,
        health: &BTreeMap<FederationId, FederationHealth>,
    ) -> anyhow::Result<(list::ActiveAssets, chrono::DateTime<Utc>)> {
        let mut connection = self.connection().await?;
        let transaction = connection
            .build_transaction()
            .isolation_level(IsolationLevel::RepeatableRead)
            .read_only(true)
            .start()
            .await?;
        let snapshot_at =
            query_value::<chrono::DateTime<Utc>>(&transaction, "SELECT statement_timestamp()", &[])
                .await?;
        let federations = query_federations(&transaction, None).await?;
        let legacy = covered_wallet_assets(&transaction, &federations, None, None).await?;
        let snapshots = query_asset_snapshots(&transaction, None).await?;
        let mut metas = query_meta_observations(&transaction, None).await?;
        transaction.commit().await?;
        drop(connection);

        let now = u64::try_from(snapshot_at.timestamp()).context("Snapshot before 1970")?;
        let rows = federations
            .iter()
            .map(|federation| {
                let group = list::group_for(
                    expiry_timestamp(metas.remove(&federation.federation_id).as_ref(), federation),
                    health
                        .get(&federation.federation_id)
                        .copied()
                        .unwrap_or(FederationHealth::Offline),
                    None,
                    now,
                );
                let deposits = match group {
                    list::FederationGroup::Active => {
                        self.combined_assets(federation, &legacy, &snapshots)?
                    }
                    _ => None,
                };
                Ok((group, deposits))
            })
            .collect::<anyhow::Result<Vec<_>>>()?;
        Ok((list::active_assets(rows)?, snapshot_at))
    }
}

/// Latest observed meta, else the config's
pub(super) fn expiry_timestamp(meta: Option<&MetaFields>, federation: &Federation) -> Option<u64> {
    meta.and_then(|meta| meta.get_as::<u64>("federation_expiry_timestamp"))
        .or_else(|| {
            federation
                .config
                .global
                .meta
                .get("federation_expiry_timestamp")
                .and_then(|value| value.parse().ok())
        })
}

/// What each federation's wallet holds: all peg-ins minus all peg-outs, read
/// in one statement with whether any wallet amount is unresolved. An
/// incomplete or negative net is unknown (`None`) and leaves the other
/// federations unaffected.
pub(super) async fn wallet_assets(
    client: &impl GenericClient,
    only: Option<FederationId>,
) -> anyhow::Result<HashMap<FederationId, Option<Amount>>> {
    let mut assets = HashMap::new();
    let mut incomplete = 0_usize;
    let mut invalid = 0_usize;
    let mut examples = Vec::new();
    for row in client
        .query(
            "SELECT ft.federation_id, ft.wallet_in_msat - ft.wallet_out_msat,
                    EXISTS (SELECT 1 FROM transaction_inputs ti
                            WHERE ti.federation_id = ft.federation_id AND ti.kind = 'wallet'
                              AND ti.amount_msat IS NULL)
                    OR EXISTS (SELECT 1 FROM transaction_outputs t_o
                               WHERE t_o.federation_id = ft.federation_id AND t_o.kind = 'wallet'
                                 AND t_o.amount_msat IS NULL)
             FROM federation_totals ft
             WHERE $1::bytea IS NULL OR ft.federation_id = $1",
            &[&federation_filter(only)],
        )
        .await?
    {
        let federation_id = federation_id_from_db(&row.get::<_, Vec<u8>>(0))?;
        if row.get::<_, bool>(2) {
            incomplete += 1;
            assets.insert(federation_id, None);
            continue;
        }
        let net = row.get::<_, i64>(1);
        let amount = u64::try_from(net).ok().map(Amount::from_msats);
        if amount.is_none() {
            invalid += 1;
            if examples.len() < MAX_INVALID_LEDGER_EXAMPLES {
                examples.push(format!("{federation_id}: {net} msat"));
            }
        }
        assets.insert(federation_id, amount);
    }
    if invalid > 0 {
        warn!(
            count = invalid,
            ?examples,
            "Negative wallet ledger balance; those federations count as unknown"
        );
    }
    if incomplete > 0 {
        debug!(
            count = incomplete,
            "Wallet amounts not resolved yet; those federations count as unknown"
        );
    }
    Ok(assets)
}

async fn read_only_tx(
    connection: &mut deadpool_postgres::Object,
) -> anyhow::Result<Transaction<'_>> {
    Ok(connection
        .build_transaction()
        .isolation_level(IsolationLevel::RepeatableRead)
        .read_only(true)
        .start()
        .await?)
}

fn classify_federation(
    federation: &Federation,
    meta: Option<&MetaFields>,
    health_map: &BTreeMap<FederationId, FederationHealth>,
    silent: &HashMap<FederationId, list::Silence>,
    now: u64,
) -> (FederationHealth, bool, list::FederationGroup) {
    let id = federation.federation_id;
    let expiry = expiry_timestamp(meta, federation);
    let health = health_map
        .get(&id)
        .copied()
        .unwrap_or(FederationHealth::Offline);
    let presumed = list::presumed_shut_down_since(expiry, health, silent.get(&id).copied(), now);
    (
        health,
        presumed.is_some(),
        list::group_for(expiry, health, presumed, now),
    )
}

pub(super) async fn query_meta_observations(
    client: &impl GenericClient,
    only: Option<FederationId>,
) -> anyhow::Result<HashMap<FederationId, MetaFields>> {
    client
        .query(
            "SELECT federation_id, data FROM federation_observations
             WHERE kind = 'meta' AND ($1::bytea IS NULL OR federation_id = $1)",
            &[&federation_filter(only)],
        )
        .await?
        .into_iter()
        .map(|row| {
            Ok((
                federation_id_from_db(&row.get::<_, Vec<u8>>(0))?,
                serde_json::from_value::<MetaFields>(row.get(1))?,
            ))
        })
        .collect()
}

async fn query_asset_snapshots(
    client: &impl GenericClient,
    only: Option<FederationId>,
) -> anyhow::Result<HashMap<(FederationId, String), Amount>> {
    client
        .query(
            "SELECT federation_id, kind, data FROM federation_observations
             WHERE kind LIKE 'assets:%' AND observed_at >= now() - INTERVAL '5 minutes'
               AND ($1::bytea IS NULL OR federation_id = $1)",
            &[&federation_filter(only)],
        )
        .await?
        .into_iter()
        .map(|row| {
            let value: serde_json::Value = row.get(2);
            Ok((
                (
                    federation_id_from_db(&row.get::<_, Vec<u8>>(0))?,
                    row.get(1),
                ),
                Amount::from_msats(value.as_u64().context("Invalid asset snapshot")?),
            ))
        })
        .collect()
}

/// Wallet ledger balances gated on contiguous session ingestion reaching
/// guardian-reported session counts, less `LIVE_SESSION_LAG` once a session is
/// stored. Without `health`, every federation needs fresh guardian health
/// (within 5 minutes); with `health`, offline federations must fully reach
/// their last quorum report, if any.
pub(super) async fn covered_wallet_assets(
    client: &impl GenericClient,
    federations: &[Federation],
    only: Option<FederationId>,
    health: Option<&BTreeMap<FederationId, FederationHealth>>,
) -> anyhow::Result<HashMap<FederationId, Option<Amount>>> {
    let legacy = wallet_assets(client, only).await?;
    let ingested = custody::session_ingestion(client, only).await?;
    let recent =
        custody::guardian_sessions(client, federations, Some(LIVE_GUARDIAN_LOOKBACK_MINUTES))
            .await?;
    let offline_feds = health
        .map(|health| {
            federations
                .iter()
                .filter(|federation| {
                    health
                        .get(&federation.federation_id)
                        .copied()
                        .unwrap_or(FederationHealth::Offline)
                        == FederationHealth::Offline
                })
                .cloned()
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    let offline_last = if offline_feds.is_empty() {
        HashMap::new()
    } else {
        custody::guardian_sessions(client, &offline_feds, None).await?
    };

    let mut covered = HashMap::with_capacity(federations.len());
    for federation in federations {
        let id = federation.federation_id;
        let Some(stored) = ingested.get(&id).copied().flatten() else {
            covered.insert(id, None);
            continue;
        };
        let is_covered = match health {
            Some(health)
                if health
                    .get(&id)
                    .copied()
                    .unwrap_or(FederationHealth::Offline)
                    == FederationHealth::Offline =>
            {
                offline_last
                    .get(&id)
                    .is_some_and(|&reported| stored >= reported)
            }
            _ => {
                let lag = if stored > 0 { LIVE_SESSION_LAG } else { 0 };
                recent
                    .get(&id)
                    .is_some_and(|&reported| stored.saturating_add(lag) >= reported)
            }
        };
        if !is_covered {
            covered.insert(id, None);
            continue;
        }
        covered.insert(id, legacy.get(&id).copied().unwrap_or(Some(Amount::ZERO)));
    }
    Ok(covered)
}

/// Latest observed meta field, else the config's
fn meta_field(meta: Option<&MetaFields>, federation: &Federation, key: &str) -> Option<String> {
    meta.and_then(|meta| meta.get_as::<String>(key))
        .or_else(|| federation.config.global.meta.get(key).cloned())
}

/// Silence of offline federations not yet past their announced expiry
async fn silent_offline(
    client: &impl GenericClient,
    federations: &[Federation],
    health: &BTreeMap<FederationId, FederationHealth>,
    metas: &HashMap<FederationId, MetaFields>,
    now: u64,
    lookback: Duration,
) -> anyhow::Result<HashMap<FederationId, list::Silence>> {
    let offline = federations
        .iter()
        .filter(|federation| {
            health
                .get(&federation.federation_id)
                .copied()
                .unwrap_or(FederationHealth::Offline)
                == FederationHealth::Offline
                && expiry_timestamp(metas.get(&federation.federation_id), federation)
                    .is_none_or(|expiry| expiry > now)
        })
        .map(|federation| federation.federation_id)
        .collect::<Vec<_>>();
    crate::federation::guardians::silence(client, &offline, now, lookback).await
}

/// First and last dated sessions for the requested federations. The caller
/// bounds `federation_ids`; each lookup is bounded by `LIMIT 1` and uses
/// `session_times_federation_estimated`.
async fn federation_session_ranges(
    connection: &impl GenericClient,
    federation_ids: &[Vec<u8>],
) -> anyhow::Result<HashMap<FederationId, (Option<u64>, Option<u64>)>> {
    #[derive(Debug, FromRow)]
    struct SessionRangeRow {
        federation_id: Vec<u8>,
        first_session_timestamp: Option<i64>,
        last_session_timestamp: Option<i64>,
    }

    query::<SessionRangeRow>(
        connection,
        "SELECT requested.federation_id,
                (SELECT EXTRACT(EPOCH FROM st.estimated_session_timestamp)::BIGINT
                 FROM session_times st
                 WHERE st.federation_id = requested.federation_id
                   AND st.estimated_session_timestamp IS NOT NULL
                 ORDER BY st.estimated_session_timestamp ASC
                 LIMIT 1) AS first_session_timestamp,
                (SELECT EXTRACT(EPOCH FROM st.estimated_session_timestamp)::BIGINT
                 FROM session_times st
                 WHERE st.federation_id = requested.federation_id
                   AND st.estimated_session_timestamp IS NOT NULL
                 ORDER BY st.estimated_session_timestamp DESC
                 LIMIT 1) AS last_session_timestamp
         FROM UNNEST($1::BYTEA[]) AS requested(federation_id)",
        &[&federation_ids],
    )
    .await?
    .into_iter()
    .map(|row| {
        let federation_id = federation_id_from_db(&row.federation_id)?;
        let invalid = row.first_session_timestamp.is_some_and(|value| value < 0)
            || row.last_session_timestamp.is_some_and(|value| value < 0);
        let range = if invalid {
            warn!(
                %federation_id,
                first_session_timestamp = ?row.first_session_timestamp,
                last_session_timestamp = ?row.last_session_timestamp,
                "Ignoring session range with a timestamp before the Unix epoch"
            );
            (None, None)
        } else {
            (
                row.first_session_timestamp.map(|value| {
                    u64::try_from(value).expect("negative session timestamps handled above")
                }),
                row.last_session_timestamp.map(|value| {
                    u64::try_from(value).expect("negative session timestamps handled above")
                }),
            )
        };
        Ok((federation_id, range))
    })
    .collect()
}

fn last_n_day_iter(now: NaiveDate, days: u32) -> impl Iterator<Item = NaiveDate> {
    (0..days)
        .rev()
        .map(move |day| now - chrono::Duration::days(day as i64))
}

#[cfg(test)]
#[path = "summary/session_range_tests.rs"]
mod session_range_tests;

#[cfg(test)]
mod tests {
    use crate::federation::summary::last_n_day_iter;

    #[test]
    fn test_day_iter() {
        let now = chrono::offset::Utc::now().date_naive();
        let days = 7;
        let last_7_days = last_n_day_iter(now, days).collect::<Vec<_>>();
        assert_eq!(last_7_days.len(), days as usize);
        assert_eq!(last_7_days[6], now);
        assert_eq!(last_7_days[0], now - chrono::Duration::days(6));
    }
}
