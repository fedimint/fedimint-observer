use anyhow::{ensure, Context};
use chrono::{DateTime, Utc};
use deadpool_postgres::{GenericClient, Object, Transaction};
use fedimint_core::config::{ClientConfig, FederationId};
use fedimint_core::encoding::{Decodable, Encodable};
use serde_json::Value;

use crate::manifold::seat_bindings::{verify_for_federation, FederationSeats};
use crate::manifold::SEAT_BINDINGS_OBSERVATION;

const BACKFILL_BATCH_SIZE: i64 = 64;

pub(super) async fn register(
    transaction: &Transaction<'_>,
    federation_id: FederationId,
    config: &ClientConfig,
) -> anyhow::Result<()> {
    let id = federation_id.consensus_encode_to_vec();
    let inserted = transaction
        .execute(
            "INSERT INTO federations (federation_id, config) VALUES ($1, $2)
             ON CONFLICT (federation_id) DO NOTHING",
            &[&id, &config.consensus_encode_to_vec()],
        )
        .await?;
    if inserted != 0 {
        store_source(transaction, &id, config).await?;
    }
    Ok(())
}

async fn store_source(
    connection: &impl GenericClient,
    id: &[u8],
    config: &ClientConfig,
) -> anyhow::Result<()> {
    let name = storable_name(id, config);
    let guardians = i32::try_from(config.global.api_endpoints.len())?;
    connection
        .execute(
            "INSERT INTO federation_activity_sources (federation_id, config_name, guardians)
             VALUES ($1, $2, $3) ON CONFLICT (federation_id) DO NOTHING",
            &[&id, &name, &guardians],
        )
        .await?;
    Ok(())
}

/// The config's name, unless PostgreSQL `TEXT` cannot hold it (a NUL byte):
/// an optional label must not block the backfill that replicas wait for
fn storable_name<'a>(id: &[u8], config: &'a ClientConfig) -> Option<&'a str> {
    let name = config.global.meta.get("federation_name")?;
    if name.contains('\0') {
        tracing::warn!(
            federation_id = %hex::encode(id),
            name_bytes = name.len(),
            "Federation name in the config contains a NUL byte; storing its Activity source without a name"
        );
        return None;
    }
    Some(name)
}

/// The migration creates the table before the worker fills it. Replicas may
/// come up only after the worker has prepared the existing federations and
/// observations.
pub(super) async fn check_backfilled(connection: &impl GenericClient) -> anyhow::Result<()> {
    let done = connection
        .query_one(
            "SELECT NOT EXISTS (
                 SELECT 1 FROM federations f
                 WHERE NOT EXISTS (SELECT 1 FROM federation_activity_sources s
                                   WHERE s.federation_id = f.federation_id)
             ) AND NOT EXISTS (
                 SELECT 1 FROM federation_observations
                 WHERE kind = $1 AND jsonb_typeof(data) = 'object'
                   AND NOT (data ? 'currently_verified')
             )",
            &[&SEAT_BINDINGS_OBSERVATION],
        )
        .await?
        .try_get::<_, bool>(0)?;
    ensure!(
        done,
        "Start the worker to backfill Activity sources before API replicas"
    );
    Ok(())
}

pub(super) async fn backfill(connection: &mut Object) -> anyhow::Result<()> {
    let mut after: Option<Vec<u8>> = None;
    loop {
        let transaction = connection.transaction().await?;
        after = backfill_batch(&transaction, after.as_deref(), BACKFILL_BATCH_SIZE).await?;
        transaction.commit().await?;
        if after.is_none() {
            return Ok(());
        }
    }
}

async fn backfill_batch(
    connection: &impl GenericClient,
    after: Option<&[u8]>,
    limit: i64,
) -> anyhow::Result<Option<Vec<u8>>> {
    let rows = connection
        .query(
            "SELECT f.federation_id, f.config, s.federation_id IS NULL AS new_source,
                    o.data->'value' AS value, o.observed_at
             FROM federations f
             LEFT JOIN federation_activity_sources s USING (federation_id)
             LEFT JOIN federation_observations o
                ON o.federation_id = f.federation_id AND o.kind = $2
               AND jsonb_typeof(o.data) = 'object' AND NOT (o.data ? 'currently_verified')
             WHERE ($1::bytea IS NULL OR f.federation_id > $1)
               AND (s.federation_id IS NULL OR o.federation_id IS NOT NULL)
             ORDER BY f.federation_id LIMIT $3",
            &[&after, &SEAT_BINDINGS_OBSERVATION, &limit],
        )
        .await?;
    let mut last = None;
    for row in rows {
        let id: Vec<u8> = row.try_get("federation_id")?;
        let config =
            ClientConfig::consensus_decode_whole(row.try_get("config")?, &Default::default())
                .with_context(|| {
                    format!(
                        "Decoding stored Activity source config for {}",
                        hex::encode(&id)
                    )
                })?;
        if row.try_get("new_source")? {
            store_source(connection, &id, &config).await?;
        }
        if let Some(observed_at) = row.try_get::<_, Option<DateTime<Utc>>>("observed_at")? {
            let value: Option<Value> = row.try_get("value")?;
            let verified =
                verify_observed_bindings(&config, value.as_ref().and_then(Value::as_str));
            // Leave fresher observations and the historical movement baseline
            // intact.
            connection
                .execute(
                    "UPDATE federation_observations
                     SET data = data || jsonb_build_object('currently_verified', $4::boolean)
                     WHERE federation_id = $1 AND kind = $2 AND observed_at = $3
                       AND NOT (data ? 'currently_verified')
                       AND data->'value' IS NOT DISTINCT FROM $5::jsonb",
                    &[
                        &id,
                        &SEAT_BINDINGS_OBSERVATION,
                        &observed_at,
                        &verified,
                        &value,
                    ],
                )
                .await?;
        }
        last = Some(id);
    }
    Ok(last)
}

fn verify_observed_bindings(config: &ClientConfig, value: Option<&str>) -> bool {
    let Some(value) = value else {
        return false;
    };
    match FederationSeats::from_config(config)
        .and_then(|seats| verify_for_federation(value, &seats))
    {
        Ok(bindings) => !bindings.is_empty(),
        Err(error) => {
            tracing::debug!(%error, "Stored Manifold seat bindings did not verify during Activity backfill");
            false
        }
    }
}

#[cfg(test)]
mod tests;
