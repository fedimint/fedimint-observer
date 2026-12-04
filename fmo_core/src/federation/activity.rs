use std::collections::{BTreeMap, BTreeSet};
use std::time::{Duration, Instant};

use anyhow::Context;
use axum::extract::{Query, State};
use axum::Json;
use chrono::{Datelike, Days, NaiveDate, Utc};
use deadpool_postgres::GenericClient;
use fedimint_core::config::{ClientConfig, FederationId};
use fedimint_core::encoding::{Decodable, Encodable};
use fmo_api_types::{
    ActivityBucket, ActivityFederation, ActivityFederationPage, ActivityInterval,
    FederationActivitySeries, ListPage,
};
use futures::TryStreamExt;
use serde::Deserialize;
use tokio::sync::Mutex;
use tokio_postgres::types::ToSql;
use tokio_postgres::{Row, RowStream};

use super::observer::federation_id_from_db;
use crate::error::ClientError;
use crate::manifold::seat_bindings::{verify_for_federation, FederationSeats};
use crate::manifold::SEAT_BINDINGS_OBSERVATION;
use crate::pagination::{decode_cursor, encode_cursor, key_text, Page};
use crate::AppState;

const DEFAULT_START_OFFSET: Days = Days::new(89);
const MAX_DAYS: i64 = 366;
const MAX_SELECTION: usize = 64;
const FEDERATION_ID_LENGTH: usize = 64;
const MAX_SEARCH_BYTES: usize = 256;
const DEFAULT_CACHE_TTL: Duration = Duration::from_secs(30);

const SERIES_SQL: &str = "
    WITH sources AS MATERIALIZED (
        SELECT f.federation_id, EXISTS (
            SELECT 1 FROM session_time_repairs r
            WHERE r.federation_id = f.federation_id
              AND (r.block_height = -1 OR r.attempted_at IS NOT NULL)
        ) AS pending
        FROM federations f
        WHERE $4::bytea[] IS NULL OR f.federation_id = ANY($4)
    ),
    availability AS (
        SELECT COUNT(*) AS federations, COUNT(*) FILTER (WHERE pending) AS pending_federations
        FROM sources
    ),
    activity AS (
        SELECT CASE $3 WHEN 'day' THEN a.day WHEN 'weekday' THEN NULL
                       ELSE date_trunc($3, a.day::timestamp)::date END AS bucket_start,
               CASE WHEN $3 = 'weekday' THEN EXTRACT(ISODOW FROM a.day)::integer END AS weekday,
               a.module, SUM(a.federation_count)::bigint AS federation_count,
               SUM(a.federation_volume_msat)::text AS federation_volume_msat,
               SUM(a.user_count)::bigint AS user_count,
               SUM(a.user_volume_msat)::text AS user_volume_msat
        FROM sources s
        JOIN federation_module_activity a USING (federation_id)
        WHERE NOT s.pending AND a.day BETWEEN $1 AND $2
        GROUP BY 1, 2, 3
    )
    SELECT federations, pending_federations,
           COALESCE(weekday::text, to_char(bucket_start, 'YYYY-MM-DD')) AS bucket,
           module, federation_count, federation_volume_msat, user_count, user_volume_msat
    FROM availability LEFT JOIN activity ON true
    ORDER BY bucket_start, weekday, module";

/// One shared result for the default view. Custom selections and dates have
/// independent cardinalities and stay out of this cache.
#[derive(Debug, Default)]
pub(crate) struct ActivityCache(Mutex<Option<(Instant, FederationActivitySeries)>>);

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Scope {
    #[default]
    All,
    Manifold,
    Selected,
}

#[derive(Debug, Default, Deserialize)]
pub(super) struct SeriesQuery {
    from: Option<NaiveDate>,
    to: Option<NaiveDate>,
    #[serde(default)]
    interval: ActivityInterval,
    #[serde(default)]
    scope: Scope,
    ids: Option<String>,
    min_guardians: Option<u16>,
    max_guardians: Option<u16>,
}

impl SeriesQuery {
    fn range(&self, today: NaiveDate) -> Result<(NaiveDate, NaiveDate), ClientError> {
        let to = self.to.unwrap_or(today);
        let from = self
            .from
            .or_else(|| to.checked_sub_days(DEFAULT_START_OFFSET))
            .ok_or_else(|| ClientError::bad_request("Invalid activity date range"))?;
        if from.year() < 1 || from > to || to > today || (to - from).num_days() >= MAX_DAYS {
            return Err(ClientError::bad_request(
                "Activity dates must cover 1 to 366 days and end on or before today (UTC)",
            ));
        }
        Ok((from, to))
    }

    fn selected_ids(&self) -> Result<Option<Vec<Vec<u8>>>, ClientError> {
        let ids = self.ids.as_deref().unwrap_or_default();
        if self.scope != Scope::Selected {
            return if ids.is_empty() {
                Ok(None)
            } else {
                Err(ClientError::bad_request("ids requires scope=selected"))
            };
        }
        if ids.is_empty() {
            return Ok(Some(Vec::new()));
        }
        if ids.len() > MAX_SELECTION * (FEDERATION_ID_LENGTH + 1) - 1 {
            return Err(ClientError::bad_request("Select up to 64 federations"));
        }

        let ids = ids
            .split(',')
            .map(|value| {
                value
                    .parse::<FederationId>()
                    .map(|id| id.consensus_encode_to_vec())
                    .map_err(|_| ClientError::bad_request("Invalid federation ID in ids"))
            })
            .collect::<Result<BTreeSet<_>, _>>()?;
        Ok(Some(ids.into_iter().collect()))
    }

    fn check_guardian_range(&self) -> Result<(), ClientError> {
        if self.min_guardians == Some(0)
            || self.max_guardians == Some(0)
            || self
                .min_guardians
                .zip(self.max_guardians)
                .is_some_and(|(min, max)| min > max)
        {
            return Err(ClientError::bad_request("Invalid guardian count range"));
        }
        Ok(())
    }

    fn includes_guardian_count(&self, count: u32) -> bool {
        self.min_guardians.is_none_or(|min| count >= u32::from(min))
            && self.max_guardians.is_none_or(|max| count <= u32::from(max))
    }

    fn needs_sources(&self) -> bool {
        self.scope != Scope::All || self.min_guardians.is_some() || self.max_guardians.is_some()
    }
}

pub(super) async fn series(
    State(state): State<AppState>,
    Query(params): Query<SeriesQuery>,
) -> crate::error::Result<Json<FederationActivitySeries>> {
    let today = Utc::now().date_naive();
    let (from, to) = params.range(today)?;
    let requested = params.selected_ids()?;
    params.check_guardian_range()?;

    let observer = &state.federation_observer;
    if !params.needs_sources()
        && params.interval == ActivityInterval::Day
        && to == today
        && today.checked_sub_days(DEFAULT_START_OFFSET) == Some(from)
    {
        let mut cached = state.activity_cache.0.lock().await;
        if let Some((stored, series)) = cached.as_ref() {
            if series.to == today && stored.elapsed() < DEFAULT_CACHE_TTL {
                return Ok(Json(series.clone()));
            }
        }

        let series = load_series(&observer.connection().await?, &params, from, to, None).await?;
        *cached = Some((Instant::now(), series.clone()));
        return Ok(Json(series));
    }

    Ok(Json(
        load_series(&observer.connection().await?, &params, from, to, requested).await?,
    ))
}

async fn load_series(
    connection: &impl GenericClient,
    params: &SeriesQuery,
    from: NaiveDate,
    to: NaiveDate,
    requested: Option<Vec<Vec<u8>>>,
) -> anyhow::Result<FederationActivitySeries> {
    let mut selected = Vec::new();
    let mut matching = None;
    if params.needs_sources() {
        let mut ids = Vec::new();
        let manifold_only = params.scope == Scope::Manifold;
        let mut rows =
            Box::pin(source_rows(connection, requested.as_deref(), manifold_only).await?);
        while let Some(row) = rows.try_next().await? {
            let (source, config) = read_source(&row)?;
            if params.includes_guardian_count(source.guardians)
                && (!manifold_only || has_verified_seats(&row, &config)?)
            {
                ids.push(source.id.consensus_encode_to_vec());
            }
            if params.scope == Scope::Selected {
                selected.push(source);
            }
        }
        selected.sort_unstable_by_key(|source| source.id);
        matching = Some(ids);
    }

    let period = match params.interval {
        ActivityInterval::Day => "day",
        ActivityInterval::Week => "week",
        ActivityInterval::Month => "month",
        ActivityInterval::Weekday => "weekday",
    };
    let rows = connection
        .query(SERIES_SQL, &[&from, &to, &period, &matching])
        .await?;
    let summary = rows.first().context("Activity query returned no summary")?;
    let mut buckets = Vec::new();
    for row in &rows {
        if let Some(bucket) = row.try_get("bucket")? {
            buckets.push(ActivityBucket {
                bucket,
                module: row.try_get("module")?,
                federation_count: count(row, "federation_count")?,
                federation_volume_msat: row
                    .try_get::<_, &str>("federation_volume_msat")?
                    .parse()?,
                user_count: count(row, "user_count")?,
                user_volume_msat: row.try_get::<_, &str>("user_volume_msat")?.parse()?,
            });
        }
    }
    Ok(FederationActivitySeries {
        from,
        to,
        interval: params.interval,
        federations: count(summary, "federations")?,
        pending_federations: count(summary, "pending_federations")?,
        selected,
        buckets,
    })
}

fn count(row: &Row, column: &str) -> anyhow::Result<u64> {
    Ok(row.try_get::<_, i64>(column)?.try_into()?)
}

#[derive(Debug, Deserialize)]
pub(super) struct SourcesQuery {
    search: Option<String>,
    after: Option<String>,
    limit: Option<u16>,
}

type SourceKey = (bool, String, FederationId);

pub(super) async fn sources(
    State(state): State<AppState>,
    Query(params): Query<SourcesQuery>,
) -> crate::error::Result<Json<ActivityFederationPage>> {
    let limit = Page::<String> {
        after: None,
        limit: params.limit,
    }
    .limit()? as usize;
    let search = params.search.as_deref().unwrap_or_default().trim();
    if search.len() > MAX_SEARCH_BYTES {
        return Err(ClientError::bad_request("Federation search is too long").into());
    }
    let needle = search.to_lowercase();
    let after = params.after.as_deref().map(decode_cursor).transpose()?;
    Ok(Json(
        read_source_page(
            &state.federation_observer.connection().await?,
            &needle,
            after,
            limit,
        )
        .await?,
    ))
}

async fn read_source_page(
    connection: &impl GenericClient,
    needle: &str,
    after: Option<SourceKey>,
    limit: usize,
) -> anyhow::Result<ActivityFederationPage> {
    let mut rows = Box::pin(source_rows(connection, None, false).await?);
    let mut page = BTreeMap::new();
    let mut total = 0;
    while let Some(row) = rows.try_next().await? {
        let (source, _) = read_source(&row)?;
        let name = source.name.as_deref().unwrap_or_default().to_lowercase();
        if !needle.is_empty()
            && !name.contains(needle)
            && !source.id.to_string().starts_with(needle)
        {
            continue;
        }
        total += 1;
        let key = (name.is_empty(), key_text(&name), source.id);
        if after.as_ref().is_some_and(|cursor| key <= *cursor) {
            continue;
        }
        page.insert(key, source);
        // Keep only the first matching page and the row that proves there is a
        // next page.
        if page.len() > limit + 1 {
            page.pop_last();
        }
    }

    let next_after = if page.len() > limit {
        page.pop_last();
        page.last_key_value().map(|(key, _)| encode_cursor(key))
    } else {
        None
    };
    Ok(ActivityFederationPage {
        federations: page.into_values().collect(),
        page: ListPage { next_after, total },
    })
}

async fn source_rows(
    connection: &impl GenericClient,
    ids: Option<&[Vec<u8>]>,
    manifold_only: bool,
) -> anyhow::Result<RowStream> {
    Ok(connection
        .query_raw(
            "SELECT f.federation_id, f.config,
                    CASE WHEN jsonb_typeof(m.data->'federation_name') = 'string'
                         THEN m.data->>'federation_name' END AS name,
                    COALESCE(b.data->'verified_pubkeys' <> '{}'::jsonb
                             AND jsonb_typeof(b.data->'verified_pubkeys') = 'object', false) AS verified,
                    CASE WHEN NOT (b.data ? 'verified_pubkeys') THEN b.data->>'value' END AS legacy_binding
             FROM federations f
             LEFT JOIN federation_observations m
                ON m.federation_id = f.federation_id AND m.kind = 'meta'
             LEFT JOIN federation_observations b
                ON $2 AND b.federation_id = f.federation_id AND b.kind = $3
             WHERE ($1::bytea[] IS NULL OR f.federation_id = ANY($1))
               AND (NOT $2 OR b.federation_id IS NOT NULL)",
            [
                &ids as &(dyn ToSql + Sync),
                &manifold_only,
                &SEAT_BINDINGS_OBSERVATION,
            ],
        )
        .await?)
}

fn read_source(row: &Row) -> anyhow::Result<(ActivityFederation, ClientConfig)> {
    let id = federation_id_from_db(row.try_get("federation_id")?)?;
    let config = ClientConfig::consensus_decode_whole(row.try_get("config")?, &Default::default())
        .context("Could not decode stored federation configuration for activity")?;
    let name = row
        .try_get::<_, Option<String>>("name")?
        .or_else(|| config.global.meta.get("federation_name").cloned());
    let guardians = u32::try_from(config.global.api_endpoints.len())?;
    Ok((
        ActivityFederation {
            id,
            name,
            guardians,
        },
        config,
    ))
}

fn has_verified_seats(row: &Row, config: &ClientConfig) -> anyhow::Result<bool> {
    if row.try_get("verified")? {
        return Ok(true);
    }
    // Legacy observations have the raw seat bindings but no cached
    // verification.
    let legacy: Option<&str> = row.try_get("legacy_binding")?;
    Ok(legacy.is_some_and(|value| {
        FederationSeats::from_config(config)
            .and_then(|seats| verify_for_federation(value, &seats))
            .is_ok_and(|bindings| !bindings.is_empty())
    }))
}

#[cfg(test)]
mod tests;
