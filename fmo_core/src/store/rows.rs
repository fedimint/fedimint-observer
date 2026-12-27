//! Writers of core's rows of a session's items, and federation id helpers.

use deadpool_postgres::Transaction;
use fedimint_core::config::FederationId;
use fedimint_core::core::ModuleInstanceId;
use fedimint_core::encoding::{Decodable, Encodable};
use fedimint_core::{PeerId, TransactionId};

pub(crate) async fn insert_input_details(
    dbtx: &Transaction<'_>,
    federation_id: FederationId,
    txid: TransactionId,
    in_index: usize,
    kind: &str,
    details: &serde_json::Value,
) -> anyhow::Result<()> {
    dbtx.execute(
        "INSERT INTO transaction_input_details VALUES ($1, $2, $3, $4, $5) ON CONFLICT DO NOTHING",
        &[
            &federation_id.consensus_encode_to_vec(),
            &txid.consensus_encode_to_vec(),
            &(in_index as i32),
            &kind,
            details,
        ],
    )
    .await?;
    Ok(())
}

pub(crate) async fn insert_output_details(
    dbtx: &Transaction<'_>,
    federation_id: FederationId,
    txid: TransactionId,
    out_index: usize,
    kind: &str,
    details: &serde_json::Value,
) -> anyhow::Result<()> {
    dbtx.execute(
        "INSERT INTO transaction_output_details VALUES ($1, $2, $3, $4, $5) ON CONFLICT DO NOTHING",
        &[
            &federation_id.consensus_encode_to_vec(),
            &txid.consensus_encode_to_vec(),
            &(out_index as i32),
            &kind,
            details,
        ],
    )
    .await?;
    Ok(())
}

pub(crate) struct CiPosition {
    pub(crate) federation_id: FederationId,
    pub(crate) session_index: u64,
    pub(crate) item_index: u64,
    pub(crate) peer: PeerId,
}

pub(crate) async fn insert_consensus_item(
    dbtx: &Transaction<'_>,
    at: &CiPosition,
    kind: &str,
    data: &serde_json::Value,
) -> anyhow::Result<()> {
    dbtx.execute(
        "INSERT INTO consensus_items VALUES ($1, $2, $3, $4, $5, $6) ON CONFLICT DO NOTHING",
        &[
            &at.federation_id.consensus_encode_to_vec(),
            &(at.session_index as i32),
            &(at.item_index as i32),
            &(at.peer.to_usize() as i32),
            &kind,
            data,
        ],
    )
    .await?;
    Ok(())
}

pub(crate) async fn insert_block_height_vote(
    dbtx: &Transaction<'_>,
    at: &CiPosition,
    height: u32,
) -> anyhow::Result<bool> {
    let Ok(height) = i32::try_from(height) else {
        return Ok(false);
    };
    dbtx.execute(
        "INSERT INTO block_height_votes VALUES ($1, $2, $3, $4, $5) ON CONFLICT DO NOTHING",
        &[
            &at.federation_id.consensus_encode_to_vec(),
            &(at.session_index as i32),
            &(at.item_index as i32),
            &(at.peer.to_usize() as i32),
            &height,
        ],
    )
    .await?;
    Ok(true)
}

pub(crate) async fn insert_unix_time_vote(
    dbtx: &Transaction<'_>,
    at: &CiPosition,
    module_instance_id: ModuleInstanceId,
    time: u64,
) -> anyhow::Result<bool> {
    let Ok(time) = i64::try_from(time) else {
        return Ok(false);
    };
    let changed = dbtx
        .execute(
            "INSERT INTO unix_time_votes
            (federation_id, session_index, item_index, proposer, time_vote, module_instance_id, time_vote_ceiling)
          SELECT $1, $2, $3, $4, $5, $6, time_vote_ceiling FROM sessions
          WHERE federation_id = $1 AND session_index = $2 AND $5::bigint BETWEEN 1231006505 AND time_vote_ceiling
         ON CONFLICT (federation_id, session_index, item_index) DO UPDATE
         SET module_instance_id = EXCLUDED.module_instance_id
         WHERE unix_time_votes.module_instance_id = -1",
            &[
                &at.federation_id.consensus_encode_to_vec(),
                &(at.session_index as i32),
                &(at.item_index as i32),
                &(at.peer.to_usize() as i32),
                &time,
                &i32::from(module_instance_id),
            ],
        )
        .await?;
    Ok(changed != 0)
}

/// A federation filter as a query parameter; NULL keeps every federation
pub(crate) fn federation_filter(only: Option<FederationId>) -> Option<Vec<u8>> {
    only.map(|federation_id| federation_id.consensus_encode_to_vec())
}

pub(crate) fn federation_id_from_db(bytes: &[u8]) -> anyhow::Result<FederationId> {
    Ok(FederationId::consensus_decode_whole(
        bytes,
        &Default::default(),
    )?)
}
