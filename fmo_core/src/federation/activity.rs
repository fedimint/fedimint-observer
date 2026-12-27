use std::collections::BTreeSet;
use std::time::{Duration, Instant};

use anyhow::Context;
use axum::extract::{Query, State};
use axum::Json;
use chrono::{Datelike, Days, NaiveDate, Utc};
use deadpool_postgres::GenericClient;
use fedimint_core::config::FederationId;
use fedimint_core::encoding::Encodable;
use fmo_api_types::{
    ActivityBucket, ActivityFederation, ActivityFederationPage, ActivityInterval,
    FederationActivitySeries, ListPage,
};
use serde::Deserialize;
use tokio::sync::Mutex;
use tokio_postgres::Row;

use crate::error::ClientError;
use crate::manifold::SEAT_BINDINGS_OBSERVATION;
use crate::pagination::{decode_cursor, encode_cursor, Page, KEY_TEXT_CHARS};
use crate::store::rows::federation_id_from_db;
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
        LEFT JOIN federation_activity_sources m
             ON ($5::integer IS NOT NULL OR $6::integer IS NOT NULL)
            AND m.federation_id = f.federation_id
        WHERE ($4::bytea[] IS NULL OR f.federation_id = ANY($4))
          AND ($5::integer IS NULL OR m.guardians >= $5)
          AND ($6::integer IS NULL OR m.guardians <= $6)
          AND (NOT $7 OR EXISTS (
                SELECT 1 FROM federation_observations b
                WHERE b.federation_id = f.federation_id AND b.kind = $8
                  AND b.data @> '{\"currently_verified\": true}'::jsonb
          ))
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

const SOURCE_PAGE_SQL: &str = "
    WITH sources AS (
        SELECT s.federation_id, s.guardians,
               COALESCE(CASE WHEN jsonb_typeof(m.data->'federation_name') = 'string'
                             THEN m.data->>'federation_name' END, s.config_name) AS name
        FROM federation_activity_sources s
        LEFT JOIN federation_observations m
          ON m.federation_id = s.federation_id AND m.kind = 'meta'
    ), matching AS NOT MATERIALIZED (
        SELECT federation_id, name, guardians,
               COALESCE(name, '') = '' AS unnamed,
               LEFT(LOWER(COALESCE(name, '')), $6) COLLATE \"C\" AS sort_name
        FROM sources
        WHERE $1 = '' OR POSITION(LOWER($1) IN LOWER(name)) > 0
           OR starts_with(encode(federation_id, 'hex'), LOWER($1))
    ), page AS (
        SELECT * FROM matching
        WHERE $2::boolean IS NULL OR (unnamed, sort_name, federation_id) > ($2, $3, $4)
        ORDER BY unnamed, sort_name, federation_id
        LIMIT $5
    )
    SELECT totals.total, page.*
    FROM (SELECT COUNT(*) AS total FROM matching) totals
    LEFT JOIN page ON true
    ORDER BY page.unnamed, page.sort_name, page.federation_id";

const SELECTED_SOURCES_SQL: &str = "
    SELECT s.federation_id, s.guardians,
           COALESCE(CASE WHEN jsonb_typeof(m.data->'federation_name') = 'string'
                         THEN m.data->>'federation_name' END, s.config_name) AS name
    FROM federation_activity_sources s
    LEFT JOIN federation_observations m
      ON m.federation_id = s.federation_id AND m.kind = 'meta'
    WHERE s.federation_id = ANY($1::bytea[])
    ORDER BY s.federation_id";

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

/// The federations a series covers: a selection always carries its IDs, so a
/// selected series can never run unfiltered
#[derive(Debug, Clone, PartialEq, Eq)]
enum Selection {
    All,
    Manifold,
    Federations(Vec<Vec<u8>>),
}

impl Selection {
    fn ids(&self) -> Option<&[Vec<u8>]> {
        match self {
            Selection::Federations(ids) => Some(ids),
            Selection::All | Selection::Manifold => None,
        }
    }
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

    fn selection(&self) -> Result<Selection, ClientError> {
        let ids = self.ids.as_deref().unwrap_or_default();
        let unselected = match self.scope {
            Scope::All => Selection::All,
            Scope::Manifold => Selection::Manifold,
            Scope::Selected => Selection::Federations(Vec::new()),
        };
        if self.scope != Scope::Selected {
            return if ids.is_empty() {
                Ok(unselected)
            } else {
                Err(ClientError::bad_request("ids requires scope=selected"))
            };
        }
        if ids.is_empty() {
            return Ok(unselected);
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
        Ok(Selection::Federations(ids.into_iter().collect()))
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
}

pub(super) async fn series(
    State(state): State<AppState>,
    Query(params): Query<SeriesQuery>,
) -> crate::error::Result<Json<FederationActivitySeries>> {
    let today = Utc::now().date_naive();
    let (from, to) = params.range(today)?;
    let selection = params.selection()?;
    params.check_guardian_range()?;

    let observer = &state.federation_observer;
    if selection == Selection::All
        && params.min_guardians.is_none()
        && params.max_guardians.is_none()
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

        let series =
            load_series(&observer.connection().await?, &params, &selection, from, to).await?;
        *cached = Some((Instant::now(), series.clone()));
        return Ok(Json(series));
    }

    Ok(Json(
        load_series(&observer.connection().await?, &params, &selection, from, to).await?,
    ))
}

async fn load_series(
    connection: &impl GenericClient,
    params: &SeriesQuery,
    selection: &Selection,
    from: NaiveDate,
    to: NaiveDate,
) -> anyhow::Result<FederationActivitySeries> {
    let requested = selection.ids();
    let selected = match requested {
        Some(ids) if !ids.is_empty() => connection
            .query(SELECTED_SOURCES_SQL, &[&ids])
            .await?
            .iter()
            .map(read_source)
            .collect::<anyhow::Result<_>>()?,
        _ => Vec::new(),
    };

    let period = match params.interval {
        ActivityInterval::Day => "day",
        ActivityInterval::Week => "week",
        ActivityInterval::Month => "month",
        ActivityInterval::Weekday => "weekday",
    };
    let rows = connection
        .query(
            SERIES_SQL,
            &[
                &from,
                &to,
                &period,
                &requested,
                &params.min_guardians.map(i32::from),
                &params.max_guardians.map(i32::from),
                &(*selection == Selection::Manifold),
                &SEAT_BINDINGS_OBSERVATION,
            ],
        )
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
    .limit()?;
    let search = params.search.as_deref().unwrap_or_default().trim();
    if search.len() > MAX_SEARCH_BYTES {
        return Err(ClientError::bad_request("Federation search is too long").into());
    }
    if search.contains('\0') {
        return Err(ClientError::bad_request("Invalid federation search").into());
    }
    let after: Option<SourceKey> = params.after.as_deref().map(decode_cursor).transpose()?;
    if after
        .as_ref()
        .is_some_and(|(_, name, _)| name.contains('\0'))
    {
        return Err(ClientError::bad_request("Invalid page cursor").into());
    }
    Ok(Json(
        read_source_page(
            &state.federation_observer.connection().await?,
            search,
            after,
            limit,
        )
        .await?,
    ))
}

async fn read_source_page(
    connection: &impl GenericClient,
    search: &str,
    after: Option<SourceKey>,
    limit: i64,
) -> anyhow::Result<ActivityFederationPage> {
    let after_unnamed = after.as_ref().map(|(unnamed, _, _)| *unnamed);
    let after_name = after.as_ref().map(|(_, name, _)| name.as_str());
    let after_id = after
        .as_ref()
        .map(|(_, _, id)| id.consensus_encode_to_vec());
    let rows = connection
        .query(
            SOURCE_PAGE_SQL,
            &[
                &search,
                &after_unnamed,
                &after_name,
                &after_id,
                &(limit + 1),
                &(KEY_TEXT_CHARS as i32),
            ],
        )
        .await?;
    let summary = rows
        .first()
        .context("Activity sources query returned no summary")?;
    let total = count(summary, "total")?;
    // The left join returns the total even when the cursor is past the last
    // source.
    let limit = usize::try_from(limit)?;
    let mut federations = Vec::new();
    for row in rows.iter().take(limit) {
        if row.try_get::<_, Option<&[u8]>>("federation_id")?.is_some() {
            federations.push(read_source(row)?);
        }
    }
    let next_after = if let Some(last) = federations.last().filter(|_| rows.len() > limit) {
        let row = &rows[limit - 1];
        let key: SourceKey = (row.try_get("unnamed")?, row.try_get("sort_name")?, last.id);
        Some(encode_cursor(&key))
    } else {
        None
    };
    Ok(ActivityFederationPage {
        federations,
        page: ListPage { next_after, total },
    })
}

fn read_source(row: &Row) -> anyhow::Result<ActivityFederation> {
    Ok(ActivityFederation {
        id: federation_id_from_db(row.try_get("federation_id")?)?,
        name: row.try_get("name")?,
        guardians: row.try_get::<_, i32>("guardians")?.try_into()?,
    })
}

#[cfg(test)]
mod tests;
