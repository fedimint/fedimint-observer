use super::{
    repair_seeded_block_times, CORE_MIGRATIONS, SEEDED_BLOCK_TIMES, UTC_BLOCK_TIMES_VERSION,
};

/// The first seeded block, 820001, was mined at 1701860884.
const FIRST_SEEDED_UTC: &str = "2023-12-06 11:08:04";

#[tokio::test]
#[ignore = "requires an isolated FMO_TEST_DATABASE"]
async fn postgres_pool_sessions_use_utc() -> anyhow::Result<()> {
    let database = std::env::var("FMO_TEST_DATABASE")?;
    let pool = crate::runtime::pool(&database, 1, false)?;
    let client = pool.get().await?;
    let row = client
        .query_one(
            "SELECT current_setting('TimeZone'), to_timestamp(1701860884)::timestamp::text",
            &[],
        )
        .await?;
    assert_eq!(row.get::<_, String>(0), "UTC");
    assert_eq!(row.get::<_, String>(1), FIRST_SEEDED_UTC);
    Ok(())
}

#[tokio::test]
#[ignore = "requires an isolated FMO_TEST_DATABASE"]
async fn postgres_upgrade_rewrites_local_seeded_block_times_in_utc() -> anyhow::Result<()> {
    let database = std::env::var("FMO_TEST_DATABASE")?;
    let pool = crate::runtime::pool(&database, 1, false)?;
    let mut db = pool.get().await?;
    let backend: i32 = db.query_one("SELECT pg_backend_pid()", &[]).await?.get(0);
    let schema = format!("fmo_test_block_time_seed_{backend}");
    let wallet_schema = format!("{schema}_wallet");
    let ln_schema = format!("{schema}_ln");
    db.batch_execute(&format!(
        "CREATE SCHEMA {schema}; SET search_path TO {schema}"
    ))
    .await?;
    for migration in &CORE_MIGRATIONS[..UTC_BLOCK_TIMES_VERSION] {
        let tx = db.transaction().await?;
        tx.batch_execute(
            &migration
                .replace("fmo_wallet", &wallet_schema)
                .replace("fmo_ln", &ln_schema),
        )
        .await?;
        tx.commit().await?;
    }

    // An older observer seeded on a server east of UTC: Auckland is UTC+13
    // in December.
    db.batch_execute("SET TimeZone = 'Pacific/Auckland'")
        .await?;
    db.batch_execute(SEEDED_BLOCK_TIMES).await?;
    db.batch_execute(
        "INSERT INTO federations VALUES ('\\x01', '\\x00');
         INSERT INTO sessions (federation_id, session_index, session)
             VALUES ('\\x01', 0, '\\x00'), ('\\x01', 1, '\\x00');
         INSERT INTO session_times VALUES
             ('\\x01', 0, 820001, (SELECT timestamp FROM block_times WHERE block_height = 820001)),
             ('\\x01', 1, 820002, (SELECT timestamp FROM block_times WHERE block_height = 820002));
         RESET TimeZone",
    )
    .await?;
    let stored: String = db
        .query_one(
            "SELECT timestamp::text FROM block_times WHERE block_height = 820001",
            &[],
        )
        .await?
        .get(0);
    assert_eq!(
        stored, "2023-12-07 00:08:04",
        "the seed followed the server's zone"
    );

    let tx = db.transaction().await?;
    tx.batch_execute(CORE_MIGRATIONS[UTC_BLOCK_TIMES_VERSION])
        .await?;
    repair_seeded_block_times(&tx).await?;
    tx.commit().await?;

    let repaired: String = db
        .query_one(
            "SELECT timestamp::text FROM block_times WHERE block_height = 820001",
            &[],
        )
        .await?
        .get(0);
    assert_eq!(repaired, FIRST_SEEDED_UTC);
    let from: i32 = db
        .query_one(
            "SELECT from_index FROM session_time_repairs
             WHERE federation_id = '\\x01' AND block_height = -1",
            &[],
        )
        .await?
        .get(0);
    assert_eq!(from, 0, "sessions dated from the seed must be rebuilt");

    // A second run finds nothing left to correct.
    db.batch_execute("DELETE FROM session_time_repairs").await?;
    let tx = db.transaction().await?;
    repair_seeded_block_times(&tx).await?;
    tx.commit().await?;
    let queued: i64 = db
        .query_one("SELECT COUNT(*) FROM session_time_repairs", &[])
        .await?
        .get(0);
    assert_eq!(queued, 0);

    db.batch_execute(&format!(
        "RESET search_path; DROP SCHEMA {schema}, {wallet_schema}, {ln_schema} CASCADE"
    ))
    .await?;
    Ok(())
}
