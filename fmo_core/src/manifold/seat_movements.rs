use std::collections::BTreeMap;

use anyhow::Context;
use axum::extract::{Path, Query, State};
use axum::Json;
use chrono::{DateTime, Utc};
use fedimint_core::config::FederationId;
use fedimint_core::encoding::Encodable;
use fmo_api_types::{ListPage, ManifoldSeatMovement, ManifoldSeatMovementPage};
use serde_json::{json, Map, Value};
use tokio_postgres::Client;

use super::seat_bindings::{verify_for_federation, FederationSeats, SEAT_BINDINGS_META_KEY};
use super::{mg_display_name, SEAT_BINDINGS_OBSERVATION};
use crate::error::ClientError;
use crate::federation::db::Federation;
use crate::module::Services;
use crate::pagination::{decode_cursor, encode_cursor, Page};
use crate::AppState;

pub(crate) async fn save_seat_bindings_observation(
    services: &Services,
    federation: &Federation,
    consensus_meta: Option<&Map<String, Value>>,
) {
    let observed_at = Utc::now();
    let value = consensus_meta
        .and_then(|meta| meta.get(SEAT_BINDINGS_META_KEY))
        .and_then(Value::as_str);
    let federation_id = federation.federation_id;
    let seats = FederationSeats::from_config(&federation.config);
    if let (Some(_), Err(error)) = (value, &seats) {
        tracing::debug!(%federation_id, %error, "Cannot verify Manifold seat bindings against the config");
    }
    let result = async {
        let mut client = services.connection().await?;
        record_seat_bindings(
            &mut client,
            federation_id,
            seats.as_ref().ok(),
            value,
            observed_at,
        )
        .await
    }
    .await;
    if let Err(error) = result {
        tracing::warn!(%federation_id, %error, "Could not persist Manifold seat bindings and movements");
    }
}

fn verified_pubkeys(seats: Option<&FederationSeats>, value: Option<&str>) -> Option<Value> {
    let bindings = match verify_for_federation(value?, seats?) {
        Ok(bindings) => bindings,
        Err(error) => {
            tracing::debug!(%error, "Ignoring an unverified Manifold directory for movement history");
            return None;
        }
    };
    Some(json!(bindings
        .into_iter()
        .map(|binding| (binding.peer_id, binding.fman_pubkey))
        .collect::<BTreeMap<_, _>>()))
}

async fn record_seat_bindings(
    client: &mut Client,
    federation_id: FederationId,
    seats: Option<&FederationSeats>,
    value: Option<&str>,
    observed_at: DateTime<Utc>,
) -> anyhow::Result<()> {
    let current = verified_pubkeys(seats, value);
    let currently_verified = current
        .as_ref()
        .and_then(Value::as_object)
        .is_some_and(|keys| !keys.is_empty());
    // The value and verification flag follow the latest observation. Keep the
    // last verified key map separately so movement detection survives gaps.
    let mut data = json!({
        "value": value,
        "currently_verified": currently_verified,
        "verified_pubkeys": current,
    });
    let federation_id = federation_id.consensus_encode_to_vec();
    let tx = client.transaction().await?;
    let inserted = tx
        .execute(
            "INSERT INTO federation_observations(federation_id, kind, data, observed_at)
             VALUES ($1, $2, $3, $4) ON CONFLICT (federation_id, kind) DO NOTHING",
            &[
                &federation_id,
                &SEAT_BINDINGS_OBSERVATION,
                &data,
                &observed_at,
            ],
        )
        .await?;
    if inserted == 1 {
        tx.commit().await?;
        return Ok(());
    }

    // Serialize comparisons, appends, and snapshot updates for this federation.
    let previous = tx
        .query_opt(
            "SELECT data FROM federation_observations
             WHERE federation_id = $1 AND kind = $2 AND observed_at < $3
             FOR UPDATE",
            &[&federation_id, &SEAT_BINDINGS_OBSERVATION, &observed_at],
        )
        .await?;
    if let Some(row) = previous {
        let previous_data: Value = row.get(0);
        let previous = match previous_data.get("verified_pubkeys") {
            Some(Value::Null) => None,
            Some(keys) => Some(keys.clone()),
            // An observation written before movement tracking can seed the baseline.
            None => verified_pubkeys(seats, previous_data.get("value").and_then(Value::as_str)),
        };
        if let (Some(old), Some(new)) = (&previous, &current) {
            if old != new {
                tx.execute(
                    "INSERT INTO fmo_manifold.seat_movements
                       (federation_id, sequence, peer_id, previous_fman_pubkey, new_fman_pubkey, observed_at)
                     SELECT $1,
                            COALESCE((SELECT sequence FROM fmo_manifold.seat_movements
                                      WHERE federation_id = $1 ORDER BY sequence DESC LIMIT 1), 0)
                                + row_number() OVER (ORDER BY new.key::integer),
                            new.key::integer, decode(old.value, 'hex'), decode(new.value, 'hex'), $4
                     FROM jsonb_each_text($2) AS old JOIN jsonb_each_text($3) AS new USING (key)
                     WHERE old.value <> new.value",
                    &[&federation_id, old, new, &observed_at],
                )
                .await?;
            }
        }
        if current.is_none() {
            data["verified_pubkeys"] = previous.unwrap_or(Value::Null);
        }
        tx.execute(
            "UPDATE federation_observations SET data = $3, observed_at = $4
             WHERE federation_id = $1 AND kind = $2",
            &[
                &federation_id,
                &SEAT_BINDINGS_OBSERVATION,
                &data,
                &observed_at,
            ],
        )
        .await?;
    }
    tx.commit().await?;
    Ok(())
}

pub(crate) async fn get_seat_movements(
    Path(federation_id): Path<FederationId>,
    Query(page): Query<Page<String>>,
    State(state): State<AppState>,
) -> crate::error::Result<Json<ManifoldSeatMovementPage>> {
    let client = state.federation_observer.connection().await?;
    Ok(Json(
        read_seat_movements(&client, federation_id, page).await?,
    ))
}

async fn read_seat_movements(
    client: &Client,
    federation_id: FederationId,
    page: Page<String>,
) -> crate::error::Result<ManifoldSeatMovementPage> {
    let limit = page.limit()?;
    let end = match page.after {
        Some(cursor) => {
            let sequence: i64 = decode_cursor(&cursor)?;
            if sequence <= 0 {
                return Err(ClientError::bad_request("Invalid page cursor").into());
            }
            sequence - 1
        }
        None => i64::MAX,
    };
    // A federation's movement sequence is contiguous. Reading its last
    // sequence gives the total without counting rows across its history.
    let rows = client
        .query(
            "SELECT movement.*, COALESCE((SELECT sequence FROM fmo_manifold.seat_movements
                                          WHERE federation_id = $1 ORDER BY sequence DESC LIMIT 1), 0)
                    AS total
             FROM federations f
             LEFT JOIN LATERAL (
                 SELECT sequence, peer_id, previous_fman_pubkey, new_fman_pubkey, observed_at
                 FROM fmo_manifold.seat_movements
                 WHERE federation_id = $1 AND sequence <= $2
                 ORDER BY sequence DESC LIMIT $3
             ) movement ON true
             WHERE f.federation_id = $1
             ORDER BY movement.sequence DESC",
            &[&federation_id.consensus_encode_to_vec(), &end, &(limit + 1)],
        )
        .await
        .context("Reading Manifold seat movements")?;
    let total = rows
        .first()
        .ok_or_else(|| {
            ClientError::not_found(format!("Federation {federation_id} is not observed"))
        })?
        .get::<_, i64>("total") as u64;
    let limit = limit as usize;
    let next_after =
        (rows.len() > limit).then(|| encode_cursor(&rows[limit - 1].get::<_, i64>("sequence")));
    let mut items = Vec::new();
    for row in rows.into_iter().take(limit) {
        let Some(sequence) = row.get::<_, Option<i64>>("sequence") else {
            continue;
        };
        let key = |column| -> [u8; 32] {
            row.get::<_, &[u8]>(column)
                .try_into()
                .expect("the movement table constrains Manifold keys to 32 bytes")
        };
        let previous = key("previous_fman_pubkey");
        let new = key("new_fman_pubkey");
        items.push(ManifoldSeatMovement {
            id: sequence.to_string(),
            peer_id: row.get::<_, i32>("peer_id") as u16,
            previous_fman_pubkey: hex::encode(previous),
            previous_display_name: mg_display_name(&previous),
            new_fman_pubkey: hex::encode(new),
            new_display_name: mg_display_name(&new),
            observed_at: row.get("observed_at"),
        });
    }
    Ok(ManifoldSeatMovementPage {
        items,
        page: ListPage { next_after, total },
    })
}

#[cfg(test)]
mod tests;
