use serde_json::json;

use super::*;
use crate::manifold::seat_bindings::tests::signed_directory_with_name;

#[tokio::test]
#[ignore = "requires an isolated FMO_WORK_TEST_DATABASE"]
async fn postgres_activity_source_metadata_upgrades_and_registers() -> anyhow::Result<()> {
    let pool = crate::runtime::pool(&std::env::var("FMO_WORK_TEST_DATABASE")?, 1, false)?;
    let mut connection = pool.get().await?;
    let tx = connection.transaction().await?;
    tx.batch_execute(
        "CREATE SCHEMA activity_source_metadata_test;
         SET LOCAL search_path TO activity_source_metadata_test;
         CREATE TABLE federations(federation_id BYTEA PRIMARY KEY, config BYTEA NOT NULL);
         CREATE TABLE federation_activity_sources(
             federation_id BYTEA PRIMARY KEY REFERENCES federations,
             config_name TEXT,
             guardians INTEGER NOT NULL
         );
         CREATE TABLE federation_observations(
             federation_id BYTEA NOT NULL REFERENCES federations,
             kind TEXT NOT NULL,
             data JSONB NOT NULL,
             observed_at TIMESTAMPTZ NOT NULL DEFAULT now(),
             PRIMARY KEY (federation_id, kind)
         );",
    )
    .await?;
    let (config, value) = signed_directory_with_name("Legacy mint");
    let valid = config.calculate_federation_id().consensus_encode_to_vec();
    let missing = vec![1_u8; 32];
    let invalid = vec![2_u8; 32];
    let current = vec![3_u8; 32];
    let baseline = json!({"0": "historical key"});
    for (id, data) in [
        (&valid, json!({"value": value})),
        (
            &missing,
            json!({"value": null, "verified_pubkeys": baseline}),
        ),
        (
            &invalid,
            json!({"value": "invalid", "verified_pubkeys": baseline}),
        ),
        (
            &current,
            json!({"value": value, "currently_verified": false}),
        ),
    ] {
        tx.execute(
            "INSERT INTO federations VALUES ($1, $2)",
            &[id, &config.consensus_encode_to_vec()],
        )
        .await?;
        tx.execute(
            "INSERT INTO federation_observations (federation_id, kind, data) VALUES ($1, $2, $3)",
            &[id, &SEAT_BINDINGS_OBSERVATION, &data],
        )
        .await?;
    }
    assert!(check_backfilled(&tx).await.is_err());
    let mut after = None;
    for _ in 0..4 {
        after = backfill_batch(&tx, after.as_deref(), 1).await?;
        assert!(after.is_some());
    }
    assert!(backfill_batch(&tx, after.as_deref(), 1).await?.is_none());
    check_backfilled(&tx).await?;
    assert!(backfill_batch(&tx, None, 1).await?.is_none());

    for (id, verified) in [
        (&valid, true),
        (&missing, false),
        (&invalid, false),
        (&current, false),
    ] {
        let row = tx
            .query_one(
                "SELECT s.config_name, s.guardians, o.data
                 FROM federation_activity_sources s JOIN federation_observations o USING (federation_id)
                 WHERE federation_id = $1 AND kind = $2",
                &[id, &SEAT_BINDINGS_OBSERVATION],
            )
            .await?;
        assert_eq!(row.get::<_, &str>("config_name"), "Legacy mint");
        assert_eq!(row.get::<_, i32>("guardians"), 4);
        let data: Value = row.get("data");
        assert_eq!(data["currently_verified"], verified);
        if id == &missing || id == &invalid {
            assert_eq!(data["verified_pubkeys"], baseline);
        }
    }

    let new: FederationId = "ab".repeat(32).parse()?;
    let mut config = config;
    config.global.meta.remove("federation_name");
    config.global.api_endpoints.pop_first();
    register(&tx, new, &config).await?;
    config
        .global
        .meta
        .insert("federation_name".to_owned(), "Disputed mint".to_owned());
    register(&tx, new, &config).await?;
    let row = tx
        .query_one(
            "SELECT config_name, guardians FROM federation_activity_sources WHERE federation_id = $1",
            &[&new.consensus_encode_to_vec()],
        )
        .await?;
    assert_eq!(row.get::<_, Option<&str>>("config_name"), None);
    assert_eq!(row.get::<_, i32>("guardians"), 3);
    check_backfilled(&tx).await?;
    tx.rollback().await?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires an isolated FMO_WORK_TEST_DATABASE"]
async fn postgres_activity_source_backfill_omits_names_text_cannot_hold() -> anyhow::Result<()> {
    let pool = crate::runtime::pool(&std::env::var("FMO_WORK_TEST_DATABASE")?, 1, false)?;
    let mut connection = pool.get().await?;
    let tx = connection.transaction().await?;
    tx.batch_execute(
        "CREATE SCHEMA activity_source_name_test;
         SET LOCAL search_path TO activity_source_name_test;
         CREATE TABLE federations(federation_id BYTEA PRIMARY KEY, config BYTEA NOT NULL);
         CREATE TABLE federation_activity_sources(
             federation_id BYTEA PRIMARY KEY REFERENCES federations,
             config_name TEXT,
             guardians INTEGER NOT NULL
         );
         CREATE TABLE federation_observations(
             federation_id BYTEA NOT NULL REFERENCES federations,
             kind TEXT NOT NULL,
             data JSONB NOT NULL,
             observed_at TIMESTAMPTZ NOT NULL DEFAULT now(),
             PRIMARY KEY (federation_id, kind)
         );",
    )
    .await?;
    let (mut config, _) = signed_directory_with_name("Legacy mint");
    config
        .global
        .meta
        .insert("federation_name".to_owned(), "Nul\0mint".to_owned());
    config
        .global
        .meta
        .insert("welcome_message".to_owned(), "Hello".to_owned());
    let stored = config.consensus_encode_to_vec();
    let existing = vec![4_u8; 32];
    tx.execute(
        "INSERT INTO federations VALUES ($1, $2)",
        &[&existing, &stored],
    )
    .await?;

    assert!(backfill_batch(&tx, None, BACKFILL_BATCH_SIZE)
        .await?
        .is_some());
    check_backfilled(&tx).await?;
    let row = tx
        .query_one(
            "SELECT s.config_name, s.guardians, f.config
             FROM federation_activity_sources s JOIN federations f USING (federation_id)
             WHERE federation_id = $1",
            &[&existing],
        )
        .await?;
    assert_eq!(row.get::<_, Option<&str>>("config_name"), None);
    assert_eq!(row.get::<_, i32>("guardians"), 4);
    assert_eq!(row.get::<_, Vec<u8>>("config"), stored);

    let new: FederationId = "cd".repeat(32).parse()?;
    register(&tx, new, &config).await?;
    let name: Option<String> = tx
        .query_one(
            "SELECT config_name FROM federation_activity_sources WHERE federation_id = $1",
            &[&new.consensus_encode_to_vec()],
        )
        .await?
        .get(0);
    assert_eq!(name, None);
    tx.rollback().await?;
    Ok(())
}
