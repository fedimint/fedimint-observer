use std::collections::BTreeMap;
use std::str::FromStr;
use std::time::Duration;

use fedimint_core::config::{ClientConfig, FederationId, GlobalClientConfig, PeerUrl};
use fedimint_core::encoding::Encodable;
use fedimint_core::module::CoreConsensusVersion;
use fedimint_core::net::api_announcement::ApiAnnouncement;
use fedimint_core::secp256k1::{Keypair, PublicKey, SecretKey, SECP256K1};
use fedimint_core::task::TaskGroup;
use fedimint_core::util::SafeUrl;
use fedimint_core::PeerId;
use futures::StreamExt;

use super::{load_guardian_endpoint_inputs, FederationObserver};
use crate::federation::api_clients::{ApiClients, ApiLimits};
use crate::federation::endpoints::GUARDIAN_ENDPOINTS_OBSERVATION_KIND;

#[path = "clock_upgrade_tests.rs"]
mod clock_upgrade_tests;

async fn endpoint_test_observer(
    pool: deadpool_postgres::Pool,
) -> anyhow::Result<FederationObserver> {
    let connectors = fedimint_connectors::ConnectorRegistry::build_from_testing_defaults()
        .bind()
        .await?;
    Ok(FederationObserver {
        connection_pool: pool.clone(),
        worker_pool: pool,
        worker_lease: None,
        worker_epoch: Some(1),
        work_budget: std::sync::Arc::new(tokio::sync::Semaphore::new(1)),
        external_io: std::sync::Arc::new(tokio::sync::Semaphore::new(1)),
        work_notifications: Default::default(),
        health_retention_days: 0,
        admin_auth: String::new(),
        esplora: esplora_client::Builder::new("http://127.0.0.1:1").build_async()?,
        task_group: TaskGroup::default(),
        api_clients: std::sync::Arc::new(std::sync::Mutex::new(ApiClients::new(
            &connectors,
            ApiLimits::default(),
        ))),
        connectors,
        federation_config_cache: Default::default(),
        guardian_endpoints: Default::default(),
        guardian_endpoint_revision: Default::default(),
        modules: crate::module::ModuleRegistry::new(Vec::new())?,
        projector_wakeups: Default::default(),
        guardian_silence: Default::default(),
        nostr_pool: Default::default(),
        spawned_federations: Default::default(),
    })
}

fn independent_endpoint_state(template: &FederationObserver) -> FederationObserver {
    FederationObserver {
        task_group: TaskGroup::default(),
        api_clients: std::sync::Arc::new(std::sync::Mutex::new(ApiClients::new(
            &template.connectors,
            ApiLimits::default(),
        ))),
        guardian_endpoints: Default::default(),
        guardian_endpoint_revision: Default::default(),
        spawned_federations: Default::default(),
        ..template.clone()
    }
}

fn endpoint_test_config() -> (FederationId, ClientConfig, PeerId, Keypair, PublicKey) {
    let peer_id = PeerId::from(0);
    let secret_key = SecretKey::from_slice(&[1; 32]).expect("valid test secret key");
    let keypair = Keypair::from_secret_key(SECP256K1, &secret_key);
    let public_key = PublicKey::from_keypair(&keypair);
    let global = GlobalClientConfig {
        api_endpoints: BTreeMap::from([(
            peer_id,
            PeerUrl {
                url: SafeUrl::from_str("wss://canonical.example.com:8173").unwrap(),
                name: "guardian-0".to_owned(),
            },
        )]),
        broadcast_public_keys: Some(BTreeMap::from([(peer_id, public_key)])),
        consensus_version: CoreConsensusVersion::new(0, 0),
        meta: BTreeMap::new(),
    };
    let federation_id = global.calculate_federation_id();
    (
        federation_id,
        ClientConfig {
            global,
            modules: BTreeMap::new(),
        },
        peer_id,
        keypair,
        public_key,
    )
}

#[tokio::test]
#[ignore = "requires an isolated FMO_TEST_DATABASE"]
async fn postgres_endpoint_restore_completes_with_one_database_connection() -> anyhow::Result<()> {
    let database = std::env::var("FMO_TEST_DATABASE")?;
    let pool = crate::runtime::pool(&database, 1, false)?;
    let connection = pool.get().await?;
    connection
        .batch_execute(
            "CREATE TEMP TABLE federation_observations(
                 federation_id BYTEA NOT NULL,
                 kind TEXT NOT NULL,
                 data JSONB NOT NULL,
                 revision BIGINT NOT NULL
             );
             CREATE TEMP TABLE federations(
                 federation_id BYTEA NOT NULL,
                 config BYTEA NOT NULL
             );
             INSERT INTO federations
                 SELECT int4send(i), '\\x00'::bytea FROM generate_series(1, 129) AS i;
             INSERT INTO federation_observations
                 SELECT int4send(i), 'guardian_endpoints', '{}'::jsonb, i
                 FROM generate_series(1, 129) AS i;",
        )
        .await?;
    drop(connection);

    let observations = tokio::time::timeout(
        Duration::from_secs(2),
        load_guardian_endpoint_inputs(&pool, 0),
    )
    .await
    .expect("endpoint restore must not wait for a second pool checkout")?;

    assert_eq!(
        observations.len(),
        128,
        "one refresh has a fixed row budget"
    );
    assert_eq!(
        observations.first().map(|row| row.get::<_, i64>(2)),
        Some(1)
    );
    assert_eq!(
        observations.last().map(|row| row.get::<_, i64>(2)),
        Some(128)
    );

    let remainder = tokio::time::timeout(
        Duration::from_secs(2),
        load_guardian_endpoint_inputs(&pool, 128),
    )
    .await
    .expect("the next cursor page must reuse the one-connection pool")?;
    assert_eq!(remainder.len(), 1);
    assert_eq!(remainder[0].get::<_, i64>(2), 129);
    Ok(())
}

/// Isolated v12 tables for running the real v13 migration
fn v12_route_schema(schema: &str) -> String {
    format!(
        "DROP SCHEMA IF EXISTS {schema} CASCADE;
         CREATE SCHEMA {schema};
         SET search_path TO {schema};
         CREATE TABLE schema_version(version INTEGER);
         INSERT INTO schema_version VALUES (12);
         CREATE TABLE federations(
             federation_id BYTEA PRIMARY KEY,
             config BYTEA NOT NULL
         );
         CREATE TABLE federation_observations(
             federation_id BYTEA NOT NULL,
             kind TEXT NOT NULL,
             data JSONB NOT NULL,
             observed_at TIMESTAMPTZ NOT NULL DEFAULT now(),
             PRIMARY KEY(federation_id, kind)
         );"
    )
}

/// The statements of the production route commit, without the merge.
async fn fenced_route_write(
    transaction: &tokio_postgres::Transaction<'_>,
    federation_id: &[u8],
) -> anyhow::Result<i64> {
    let state = transaction
        .query_one(
            "SELECT worker_epoch, last_revision
             FROM guardian_endpoint_write_state
             WHERE singleton = TRUE
             FOR UPDATE",
            &[],
        )
        .await?;
    let epoch: i64 = state.get(0);
    let revision = state.get::<_, i64>(1) + 1;
    transaction
        .query_one(
            "SELECT set_config('fmo.guardian_endpoint_worker_epoch', $1, TRUE)",
            &[&epoch.to_string()],
        )
        .await?;
    transaction
        .execute(
            "UPDATE guardian_endpoint_write_state SET last_revision = $1",
            &[&revision],
        )
        .await?;
    transaction
        .execute(
            "INSERT INTO federation_observations(federation_id, kind, data, revision)
             VALUES ($1, 'guardian_endpoints', '{}', $2)",
            &[&federation_id, &revision],
        )
        .await?;
    Ok(revision)
}

#[tokio::test]
#[ignore = "requires an isolated FMO_TEST_DATABASE"]
async fn postgres_guardian_route_migration_fences_revisions() -> anyhow::Result<()> {
    const SCHEMA: &str = "fmo_test_guardian_route_fence";
    let database = std::env::var("FMO_TEST_DATABASE")?;
    let (mut first, first_driver) =
        tokio_postgres::connect(&database, tokio_postgres::NoTls).await?;
    let first_driver = tokio::spawn(first_driver);
    first.batch_execute(&v12_route_schema(SCHEMA)).await?;
    first
        .batch_execute(
            "INSERT INTO federation_observations(federation_id, kind, data) VALUES
                 ('\\x01', 'guardian_endpoints', '{\"0\": {
                     \"url\": \"wss://legacy.example.com/\",
                     \"nonce\": 1,
                     \"announcement\": {\"signature\": \"aa\", \"api_announcement\": {
                         \"nonce\": 1, \"api_url\": \"wss://legacy.example.com/\"}}
                 }}'),
                 ('\\x02', 'meta', '{\"url\": \"kept\", \"announcement\": \"kept\"}');",
        )
        .await?;
    first
        .batch_execute(include_str!("../../schema/v13.sql"))
        .await?;

    let backfilled = first
        .query(
            "SELECT kind, revision FROM federation_observations ORDER BY kind",
            &[],
        )
        .await?
        .into_iter()
        .map(|row| (row.get::<_, String>(0), row.get::<_, Option<i64>>(1)))
        .collect::<Vec<_>>();
    assert_eq!(
        backfilled,
        vec![
            ("guardian_endpoints".to_owned(), Some(1)),
            ("meta".to_owned(), None)
        ],
        "only existing route rows receive a revision"
    );
    let migrated = first
        .query(
            "SELECT kind, data FROM federation_observations ORDER BY kind",
            &[],
        )
        .await?
        .into_iter()
        .map(|row| row.get::<_, serde_json::Value>(1))
        .collect::<Vec<_>>();
    assert_eq!(
        migrated,
        vec![
            serde_json::json!({"0": {
                "signature": "aa",
                "api_announcement": {"nonce": 1, "api_url": "wss://legacy.example.com/"}
            }}),
            serde_json::json!({"url": "kept", "announcement": "kept"}),
        ],
        "legacy route rows keep only the signed announcement; other kinds are untouched"
    );
    let state = first
        .query_one(
            "SELECT worker_epoch, last_revision FROM guardian_endpoint_write_state",
            &[],
        )
        .await?;
    assert_eq!((state.get::<_, i64>(0), state.get::<_, i64>(1)), (0, 1));
    assert_eq!(
        first
            .query_one("SELECT max(version) FROM schema_version", &[])
            .await?
            .get::<_, i32>(0),
        13
    );
    first
        .execute(
            "INSERT INTO federation_observations(federation_id, kind, data)
             VALUES ('\\x02', 'meta', '{\"updated\":true}')
             ON CONFLICT(federation_id, kind) DO UPDATE SET data = EXCLUDED.data",
            &[],
        )
        .await?;
    first
        .execute(
            "UPDATE guardian_endpoint_write_state SET worker_epoch = 1",
            &[],
        )
        .await?;

    let first_transaction = first.transaction().await?;
    let first_revision = fenced_route_write(&first_transaction, &[2]).await?;

    let (mut second, second_driver) =
        tokio_postgres::connect(&database, tokio_postgres::NoTls).await?;
    let second_driver = tokio::spawn(second_driver);
    second
        .batch_execute(&format!("SET search_path TO {SCHEMA}"))
        .await?;
    let second_write = tokio::spawn(async move {
        let transaction = second.transaction().await?;
        let revision = fenced_route_write(&transaction, &[3]).await?;
        transaction.commit().await?;
        anyhow::Ok(revision)
    });

    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(
        !second_write.is_finished(),
        "the next revision must wait for the earlier transaction to commit"
    );
    first_transaction.commit().await?;
    let second_revision = second_write.await??;

    let revisions = first
        .query(
            "SELECT revision FROM federation_observations
             WHERE kind = 'guardian_endpoints'
             ORDER BY revision",
            &[],
        )
        .await?
        .into_iter()
        .map(|row| row.get::<_, i64>(0))
        .collect::<Vec<_>>();
    assert_eq!(revisions, vec![1, 2, 3]);
    assert_eq!((first_revision, second_revision), (2, 3));

    for (setting, case) in [("", "missing"), ("0", "stale")] {
        let transaction = first.transaction().await?;
        transaction
            .query_one(
                "SELECT set_config('fmo.guardian_endpoint_worker_epoch', $1, TRUE)",
                &[&setting],
            )
            .await?;
        let rejected = transaction
            .execute(
                "INSERT INTO federation_observations(federation_id, kind, data, revision)
                 VALUES ('\\x04', 'guardian_endpoints', '{}', 4)",
                &[],
            )
            .await
            .expect_err("a route write without the current worker epoch must fail");
        assert!(
            rejected
                .as_db_error()
                .is_some_and(|error| error.message().contains("stale or missing worker epoch")),
            "{case} epoch"
        );
        transaction.rollback().await?;
    }

    first
        .batch_execute(&format!("DROP SCHEMA {SCHEMA} CASCADE"))
        .await?;
    first_driver.abort();
    second_driver.abort();
    Ok(())
}

/// A session holding the worker lock, like the worker's lease
async fn lease_session(database: &str, schema: &str) -> anyhow::Result<tokio_postgres::Client> {
    let (client, connection) = tokio_postgres::connect(database, tokio_postgres::NoTls).await?;
    tokio::spawn(async move {
        if let Err(error) = connection.await {
            tracing::debug!(%error, "Test lease session ended");
        }
    });
    client
        .batch_execute(&format!("SET search_path TO {schema}"))
        .await?;
    let (class_id, object_id) = crate::runtime::WORKER_LOCK;
    client
        .execute("SELECT pg_advisory_lock($1, $2)", &[&class_id, &object_id])
        .await?;
    Ok(client)
}

async fn stored_route_revision(
    pool: &deadpool_postgres::Pool,
    federation_id: FederationId,
) -> anyhow::Result<i64> {
    Ok(pool
        .get()
        .await?
        .query_one(
            "SELECT revision FROM federation_observations
             WHERE federation_id = $1 AND kind = $2",
            &[
                &federation_id.consensus_encode_to_vec(),
                &GUARDIAN_ENDPOINTS_OBSERVATION_KIND,
            ],
        )
        .await?
        .get(0))
}

#[tokio::test]
#[ignore = "requires an isolated FMO_TEST_DATABASE"]
async fn postgres_worker_and_replica_share_rotations_without_downgrade() -> anyhow::Result<()> {
    let database = std::env::var("FMO_TEST_DATABASE")?;
    let pool = crate::runtime::pool(&database, 1, false)?;
    let (federation_id, config, peer_id, keypair, public_key) = endpoint_test_config();
    const SCHEMA: &str = "fmo_test_guardian_route_rotation";
    let connection = pool.get().await?;
    connection.batch_execute(&v12_route_schema(SCHEMA)).await?;
    connection
        .batch_execute(include_str!("../../schema/v13.sql"))
        .await?;
    connection
        .execute(
            "INSERT INTO federations(federation_id, config) VALUES ($1, $2)",
            &[
                &federation_id.consensus_encode_to_vec(),
                &config.consensus_encode_to_vec(),
            ],
        )
        .await?;
    drop(connection);

    let first_lease = lease_session(&database, SCHEMA).await?;
    assert_eq!(super::claim_worker_epoch(&first_lease).await?, 1);
    let mut worker = endpoint_test_observer(pool.clone()).await?;
    worker.api_clients = std::sync::Arc::new(std::sync::Mutex::new(ApiClients::new(
        &worker.connectors,
        ApiLimits::with_urls_per_guardian(1),
    )));
    let replica = independent_endpoint_state(&worker);

    let first_url = SafeUrl::from_str("wss://first-rotation.example.com:8173")?;
    let first_announcement = ApiAnnouncement::new(first_url.clone(), 1).sign(SECP256K1, &keypair);
    let first_routes = BTreeMap::from([(
        peer_id,
        crate::federation::endpoints::VerifiedRoute::verify(
            first_announcement.clone(),
            &public_key,
        )
        .expect("the first route is signed by its guardian"),
    )]);
    worker
        .update_guardian_endpoints(federation_id, &first_routes)
        .await?;
    let (selected, _) = worker.selected_api(&config.global)?;
    assert_eq!(selected.get(&peer_id), Some(&first_url));
    replica.load_guardian_endpoint_batch().await?;

    let second_url = SafeUrl::from_str("wss://second-rotation.example.com:8173")?;
    let second_announcement = ApiAnnouncement::new(second_url.clone(), 2).sign(SECP256K1, &keypair);
    let second_routes = BTreeMap::from([(
        peer_id,
        crate::federation::endpoints::VerifiedRoute::verify(second_announcement, &public_key)
            .expect("the second route is signed by its guardian"),
    )]);
    worker
        .update_guardian_endpoints(federation_id, &second_routes)
        .await?;
    replica.load_guardian_endpoint_batch().await?;

    assert_eq!(
        replica
            .latest_api_peers(federation_id, &config.global)
            .get(&peer_id),
        Some(&second_url),
        "the independent replica must adopt the worker's second rotation"
    );
    let (selected, _) = replica.selected_api(&config.global)?;
    assert_eq!(selected.get(&peer_id), Some(&second_url));

    assert_eq!(
        worker
            .latest_api_peers(federation_id, &config.global)
            .get(&peer_id),
        Some(&second_url)
    );
    let (selected, _) = worker.selected_api(&config.global)?;
    assert_eq!(selected.get(&peer_id), Some(&first_url));
    assert_eq!(worker.route_admission_status().1, 1);

    let revision_before_stale = stored_route_revision(&pool, federation_id).await?;

    let stale_worker = independent_endpoint_state(&worker);
    stale_worker
        .update_guardian_endpoints(federation_id, &first_routes)
        .await?;
    let revision_after_stale = stored_route_revision(&pool, federation_id).await?;
    assert_eq!(
        revision_after_stale, revision_before_stale,
        "a stale proposal must not rewrite the durable row"
    );

    let fresh_replica = independent_endpoint_state(&worker);
    fresh_replica.load_guardian_endpoint_batch().await?;

    assert_eq!(
        fresh_replica
            .latest_api_peers(federation_id, &config.global)
            .get(&peer_id),
        Some(&second_url),
        "a fresh replica must see the newer durable nonce after a stale worker write"
    );
    let (selected, _) = fresh_replica.selected_api(&config.global)?;
    assert_eq!(selected.get(&peer_id), Some(&second_url));

    let unleased = pool.get().await?;
    assert!(super::claim_worker_epoch(&unleased).await.is_err());
    drop(unleased);
    drop(first_lease);
    let second_lease = lease_session(&database, SCHEMA).await?;
    assert_eq!(super::claim_worker_epoch(&second_lease).await?, 2);
    let third_announcement = ApiAnnouncement::new(
        SafeUrl::from_str("wss://third-rotation.example.com:8173")?,
        3,
    )
    .sign(SECP256K1, &keypair);
    let third_routes = BTreeMap::from([(
        peer_id,
        crate::federation::endpoints::VerifiedRoute::verify(third_announcement, &public_key)
            .expect("the third route is signed by its guardian"),
    )]);
    let fenced = stale_worker
        .update_guardian_endpoints(federation_id, &third_routes)
        .await
        .expect_err("the old worker epoch must not publish after handoff");
    assert!(format!("{fenced:#}").contains("worker epoch changed"));
    let revision_after_handoff = stored_route_revision(&pool, federation_id).await?;
    assert_eq!(revision_after_handoff, revision_before_stale);
    assert_eq!(
        config.calculate_federation_id(),
        federation_id,
        "dynamic routes must not mutate canonical federation identity"
    );
    pool.get()
        .await?
        .batch_execute(&format!("DROP SCHEMA {SCHEMA} CASCADE"))
        .await?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires an isolated FMO_TEST_DATABASE"]
async fn postgres_totals_keep_the_counters_when_the_asset_read_stalls_or_fails(
) -> anyhow::Result<()> {
    use fedimint_core::Amount;
    use fmo_api_types::FederationHealth;

    use crate::federation::list::ActiveAssets;

    let database = std::env::var("FMO_TEST_DATABASE")?;
    let active = summary_test_config("wss://active.example.com", None);
    let offline = summary_test_config("wss://offline.example.com", None);
    let expired = summary_test_config("wss://expired.example.com", None);
    let silent = summary_test_config("wss://silent.example.com", None);
    let gap = summary_test_config("wss://gap.example.com", None);
    let replied = summary_test_config("wss://replied.example.com", None);
    let active_id = active.global.calculate_federation_id();
    let offline_id = offline.global.calculate_federation_id();
    let expired_id = expired.global.calculate_federation_id();
    let silent_id = silent.global.calculate_federation_id();
    let gap_id = gap.global.calculate_federation_id();
    let replied_id = replied.global.calculate_federation_id();
    let pool = crate::runtime::pool(&database, 1, false)?;
    let connection = pool.get().await?;
    connection
        .batch_execute(
            "CREATE TEMP TABLE federations(federation_id BYTEA NOT NULL, config BYTEA NOT NULL);
             CREATE TEMP TABLE federation_observations(
                 federation_id BYTEA NOT NULL,
                 kind TEXT NOT NULL,
                 data JSONB NOT NULL,
                 observed_at TIMESTAMPTZ NOT NULL DEFAULT now()
             );
             CREATE TEMP TABLE federation_totals(
                 tx_count BIGINT NOT NULL,
                 tx_volume_msat BIGINT NOT NULL
             );
             CREATE TEMP TABLE session_time_repairs(block_height INTEGER, attempted_at TIMESTAMPTZ);
             CREATE TEMP TABLE federation_daily_activity(day DATE, tx_count BIGINT, volume_msat BIGINT);
             CREATE TEMP TABLE observer_daily_custody(
                 day DATE, assets_msat BIGINT, reporting BIGINT, unknown BIGINT, observed_federations BIGINT,
                 estimated BOOLEAN NOT NULL DEFAULT false
             );
             CREATE TEMP TABLE guardian_health_hourly(
                 federation_id BYTEA NOT NULL, guardian_id INTEGER NOT NULL, hour TIMESTAMP NOT NULL,
                 online_samples INTEGER NOT NULL, samples INTEGER NOT NULL DEFAULT 60,
                 polled_s BIGINT NOT NULL DEFAULT 3600
             );
             INSERT INTO federation_totals VALUES (5, 7000), (2, 1000);
             INSERT INTO session_time_repairs VALUES (-1, NULL);
             INSERT INTO federation_daily_activity VALUES
                 ((now() AT TIME ZONE 'UTC')::date - 15, 100, 100000),
                 ((now() AT TIME ZONE 'UTC')::date - 14, 1, 300),
                 ((now() AT TIME ZONE 'UTC')::date - 1, 2, 500),
                 ((now() AT TIME ZONE 'UTC')::date - 1, 3, 1500),
                 ((now() AT TIME ZONE 'UTC')::date, 100, 100000);
             INSERT INTO observer_daily_custody VALUES
                 ((now() AT TIME ZONE 'UTC')::date - 91, 999, 1, 0, NULL, false),
                 ((now() AT TIME ZONE 'UTC')::date - 2, 1000, 1, 0, NULL, true),
                 ((now() AT TIME ZONE 'UTC')::date - 1, 1300, 1, 1, 2, false);",
        )
        .await?;
    connection
        .execute(
            "INSERT INTO federations VALUES ($1, $2), ($3, $4), ($5, $6), ($7, $8), ($9, $10), ($11, $12)",
            &[
                &active_id.consensus_encode_to_vec(),
                &active.consensus_encode_to_vec(),
                &offline_id.consensus_encode_to_vec(),
                &offline.consensus_encode_to_vec(),
                &expired_id.consensus_encode_to_vec(),
                &expired.consensus_encode_to_vec(),
                &silent_id.consensus_encode_to_vec(),
                &silent.consensus_encode_to_vec(),
                &gap_id.consensus_encode_to_vec(),
                &gap.consensus_encode_to_vec(),
                &replied_id.consensus_encode_to_vec(),
                &replied.consensus_encode_to_vec(),
            ],
        )
        .await?;
    connection
        .execute(
            "INSERT INTO guardian_health_hourly
             SELECT $1::bytea, 0, date_trunc('hour', now() AT TIME ZONE 'UTC') - INTERVAL '1 hour', 1
             UNION ALL
             SELECT federation_id, 0, date_trunc('hour', now() AT TIME ZONE 'UTC') - INTERVAL '40 days', 1
             FROM UNNEST($2::bytea[]) AS federation_id
             UNION ALL
             SELECT federation_id, guardian_id, hour,
                    (federation_id = $3::bytea AND guardian_id = 1
                     AND hour = date_trunc('hour', now() AT TIME ZONE 'UTC') - INTERVAL '2 days')::int
             FROM UNNEST($4::bytea[]) AS federation_id,
                  generate_series(0, 1) AS guardian_id,
                  generate_series(date_trunc('hour', now() AT TIME ZONE 'UTC') - INTERVAL '30 days',
                                  date_trunc('hour', now() AT TIME ZONE 'UTC') - INTERVAL '1 hour',
                                  INTERVAL '1 hour') AS hour",
            &[
                &offline_id.consensus_encode_to_vec(),
                &vec![
                    silent_id.consensus_encode_to_vec(),
                    gap_id.consensus_encode_to_vec(),
                ],
                &replied_id.consensus_encode_to_vec(),
                &vec![
                    silent_id.consensus_encode_to_vec(),
                    replied_id.consensus_encode_to_vec(),
                ],
            ],
        )
        .await?;
    connection
        .execute(
            "INSERT INTO federation_observations (federation_id, kind, data) VALUES ($1, 'meta', $2)",
            &[
                &expired_id.consensus_encode_to_vec(),
                &serde_json::json!({"federation_expiry_timestamp": 0}),
            ],
        )
        .await?;
    drop(connection);
    let observer = endpoint_test_observer(pool).await?;
    let health = BTreeMap::from([
        (active_id, FederationHealth::Online),
        (offline_id, FederationHealth::Offline),
        (expired_id, FederationHealth::Online),
        (silent_id, FederationHealth::Offline),
        (gap_id, FederationHealth::Offline),
        (replied_id, FederationHealth::Offline),
    ]);
    let deadline = Duration::from_millis(50);
    let counters = |totals: &fmo_api_types::FedimintTotals| {
        (totals.federations, totals.tx_count, totals.tx_volume)
    };
    let expected = (2, 7, Amount::from_msats(8_000));

    let stalled = tokio::time::timeout(
        Duration::from_secs(5),
        observer.totals_with(
            &health,
            std::future::pending::<anyhow::Result<ActiveAssets>>(),
            deadline,
        ),
    )
    .await
    .expect("a stalled asset read must not hold back the counters")?;
    assert_eq!(counters(&stalled), expected);
    assert_eq!(stalled.observed_federations, Some(6));
    assert_eq!(stalled.active_federations, Some(1));
    assert_eq!(
        stalled.offline_federations,
        Some(3),
        "a month of unanswered polls presumes a shut down; a collector gap or one reply below quorum stays offline"
    );
    assert!(stalled.activity_pending);
    assert_eq!(stalled.recent_activity.len(), 14);
    assert_eq!(stalled.recent_activity[0].num_transactions, 1);
    assert_eq!(stalled.recent_activity[1].num_transactions, 0);
    assert_eq!(stalled.recent_activity[13].num_transactions, 5);
    assert_eq!(stalled.recent_activity[13].amount_transferred.msats, 2_000);
    assert_eq!(stalled.custody_history.len(), 2);
    assert_eq!(stalled.custody_history[0].observed_federations, None);
    assert!(stalled.custody_history[0].estimated);
    assert!(!stalled.custody_history[1].estimated);
    assert_eq!(stalled.custody_history[1].assets.msats, 1_300);
    assert_eq!(stalled.custody_history[1].unknown, 1);
    assert_eq!(stalled.custody_history[1].observed_federations, Some(2));
    assert_eq!(
        stalled.activity_today,
        stalled.custody_history[1].day.succ_opt()
    );
    assert_eq!(
        (
            stalled.active_assets,
            stalled.active_assets_unknown,
            stalled.active_assets_reporting
        ),
        (None, None, None)
    );

    let failed = observer
        .totals_with(
            &health,
            async { Err(anyhow::anyhow!("Negative wallet balance")) },
            deadline,
        )
        .await?;
    assert_eq!(counters(&failed), expected);
    assert_eq!(failed.active_assets, None);

    let partial = observer
        .totals_with(
            &health,
            async {
                Ok(ActiveAssets {
                    held: Amount::from_msats(1_400),
                    reporting: 1,
                    unknown: 1,
                })
            },
            deadline,
        )
        .await?;
    assert_eq!(counters(&partial), expected);
    assert_eq!(
        (
            partial.active_assets,
            partial.active_assets_unknown,
            partial.active_assets_reporting
        ),
        (Some(Amount::from_msats(1_400)), Some(1), Some(1))
    );
    Ok(())
}

#[tokio::test]
#[ignore = "requires an isolated FMO_TEST_DATABASE"]
async fn postgres_totals_report_each_of_the_last_twelve_completed_months() -> anyhow::Result<()> {
    let database = std::env::var("FMO_TEST_DATABASE")?;
    let pool = crate::runtime::pool(&database, 1, false)?;
    pool.get()
        .await?
        .batch_execute(
            "CREATE TEMP TABLE federations(federation_id BYTEA NOT NULL, config BYTEA NOT NULL);
             CREATE TEMP TABLE federation_observations(
                 federation_id BYTEA NOT NULL,
                 kind TEXT NOT NULL,
                 data JSONB NOT NULL,
                 observed_at TIMESTAMPTZ NOT NULL DEFAULT now()
             );
             CREATE TEMP TABLE federation_totals(tx_count BIGINT NOT NULL, tx_volume_msat BIGINT NOT NULL);
             CREATE TEMP TABLE session_time_repairs(block_height INTEGER, attempted_at TIMESTAMPTZ);
             CREATE TEMP TABLE federation_daily_activity(day DATE, tx_count BIGINT, volume_msat BIGINT);
             CREATE TEMP TABLE observer_daily_custody(
                 day DATE, assets_msat BIGINT, reporting BIGINT, unknown BIGINT, observed_federations BIGINT,
                 estimated BOOLEAN NOT NULL DEFAULT false
             );
             INSERT INTO federation_daily_activity
             SELECT month::date + offset_days, tx_count, volume_msat
             FROM (SELECT date_trunc('month', now() AT TIME ZONE 'UTC') AS current) AS bounds,
             LATERAL (VALUES
                 (current, 0, 1000, 100000),
                 (current - interval '1 month', 0, 2, 200),
                 (current, -1, 5, 500),
                 (current - interval '12 months', 0, 3, 300),
                 (current - interval '12 months', -1, 1000, 100000)
             ) AS rows(month, offset_days, tx_count, volume_msat);",
        )
        .await?;
    let observer = endpoint_test_observer(pool).await?;

    let totals = observer
        .totals_with(
            &BTreeMap::new(),
            async { Err(anyhow::anyhow!("No assets in this test")) },
            Duration::from_millis(50),
        )
        .await?;
    let months: Vec<_> = totals
        .recent_months
        .iter()
        .map(|month| (month.num_transactions, month.amount_transferred.msats))
        .collect();
    let mut expected = vec![(0, 0); 12];
    expected[0] = (3, 300);
    expected[11] = (7, 700);
    assert_eq!(months, expected);
    Ok(())
}

fn summary_test_config(guardian_url: &str, name: Option<&str>) -> ClientConfig {
    let (_, mut config, peer_id, ..) = endpoint_test_config();
    config
        .global
        .api_endpoints
        .get_mut(&peer_id)
        .expect("test config has a guardian")
        .url = SafeUrl::from_str(guardian_url).unwrap();
    if let Some(name) = name {
        config
            .global
            .meta
            .insert("federation_name".to_owned(), name.to_owned());
    }
    config
}

#[tokio::test]
#[ignore = "requires an isolated FMO_TEST_DATABASE"]
async fn postgres_one_federation_summary_reads_only_its_own_rows() -> anyhow::Result<()> {
    use fedimint_core::invite_code::InviteCode;
    use fedimint_core::Amount;
    use fmo_api_types::FederationHealth;

    let database = std::env::var("FMO_TEST_DATABASE")?;
    let pool = crate::runtime::pool(&database, 1, false)?;
    let alpha = summary_test_config("wss://alpha.example.com", None);
    let bravo = summary_test_config("wss://bravo.example.com", Some("Bravo"));
    let alpha_id = alpha.global.calculate_federation_id();
    let bravo_id = bravo.global.calculate_federation_id();
    assert_ne!(alpha_id, bravo_id);
    let bravo_invite = InviteCode::new(
        SafeUrl::from_str("wss://bravo.example.com")?,
        PeerId::from(0),
        bravo_id,
        None,
    )
    .to_string();

    let connection = pool.get().await?;
    connection
        .batch_execute(
            "CREATE TEMP TABLE federations(federation_id BYTEA NOT NULL, config BYTEA NOT NULL);
             CREATE TEMP TABLE sessions(
                 federation_id BYTEA NOT NULL,
                 session_index INTEGER NOT NULL
             );
             CREATE TEMP TABLE federation_session_counts(
                 federation_id BYTEA PRIMARY KEY,
                 session_count BIGINT NOT NULL
             );
             CREATE TEMP TABLE guardian_health(
                 federation_id BYTEA NOT NULL,
                 time TIMESTAMP NOT NULL,
                 guardian_id INTEGER NOT NULL,
                 status JSONB
             );
             CREATE TEMP TABLE guardian_health_hourly(
                 federation_id BYTEA NOT NULL,
                 guardian_id INTEGER NOT NULL,
                 hour TIMESTAMP NOT NULL,
                 online_samples INTEGER NOT NULL,
                 samples INTEGER NOT NULL DEFAULT 60,
                 polled_s BIGINT NOT NULL DEFAULT 3600
             );
             CREATE TEMP TABLE federation_totals(
                 federation_id BYTEA NOT NULL,
                 wallet_in_msat BIGINT NOT NULL,
                 wallet_out_msat BIGINT NOT NULL
             );
             CREATE TEMP TABLE transaction_inputs(federation_id BYTEA, kind TEXT, amount_msat BIGINT);
             CREATE TEMP TABLE transaction_outputs(federation_id BYTEA, kind TEXT, amount_msat BIGINT);
             CREATE TEMP TABLE federation_observations(
                 federation_id BYTEA NOT NULL,
                 kind TEXT NOT NULL,
                 data JSONB NOT NULL,
                 observed_at TIMESTAMPTZ NOT NULL DEFAULT now()
             );
             CREATE TEMP TABLE federation_daily_activity(
                 federation_id BYTEA NOT NULL,
                 day DATE NOT NULL,
                 tx_count BIGINT NOT NULL,
                 volume_msat BIGINT NOT NULL
             );
             CREATE TEMP TABLE nostr_votes(
                 event_id BYTEA NOT NULL,
                 federation_id BYTEA NOT NULL,
                 star_vote INTEGER,
                 event JSONB NOT NULL
             );",
        )
        .await?;
    let alpha_key = alpha_id.consensus_encode_to_vec();
    let bravo_key = bravo_id.consensus_encode_to_vec();
    connection
        .execute(
            "INSERT INTO federations VALUES ($1, $2), ($3, $4)",
            &[
                &alpha_key,
                &alpha.consensus_encode_to_vec(),
                &bravo_key,
                &bravo.consensus_encode_to_vec(),
            ],
        )
        .await?;
    connection
        .execute(
            "INSERT INTO sessions
             SELECT fed, idx FROM (VALUES ($1::bytea), ($2::bytea)) AS feds(fed), generate_series(0, 4) AS idx",
            &[&alpha_key, &bravo_key],
        )
        .await?;
    connection
        .execute(
            "INSERT INTO federation_session_counts VALUES ($1, 5), ($2, 5)",
            &[&alpha_key, &bravo_key],
        )
        .await?;
    connection
        .execute(
            "INSERT INTO guardian_health VALUES
                 ($1, now() AT TIME ZONE 'UTC', 0, '{\"federation\": {\"session_count\": 5}}'),
                 ($2, (now() AT TIME ZONE 'UTC') - INTERVAL '1 hour', 0, '{\"federation\": {\"session_count\": 5}}')",
            &[&alpha_key, &bravo_key],
        )
        .await?;
    connection
        .execute(
            "INSERT INTO guardian_health_hourly
             SELECT federation_id, guardian_id, date_trunc('hour', time), 1 FROM guardian_health",
            &[],
        )
        .await?;
    connection
        .execute(
            "INSERT INTO federation_totals VALUES ($1, 5000, 1000), ($2, 9000, 0)",
            &[&alpha_key, &bravo_key],
        )
        .await?;
    connection
        .execute(
            "INSERT INTO federation_observations (federation_id, kind, data) VALUES ($1, 'meta', $2)",
            &[
                &alpha_key,
                &serde_json::json!({
                    "federation_name": "Alpha",
                    "federation_successor": bravo_invite,
                }),
            ],
        )
        .await?;
    connection
        .execute(
            "INSERT INTO federation_daily_activity VALUES
                 ($1, (now() AT TIME ZONE 'UTC')::date, 3, 3000),
                 ($2, (now() AT TIME ZONE 'UTC')::date, 7, 7000)",
            &[&alpha_key, &bravo_key],
        )
        .await?;
    connection
        .execute(
            "INSERT INTO nostr_votes VALUES
                 ('\\x01', $1, 4, '{\"pubkey\": \"one\", \"created_at\": 1}'),
                 ('\\x02', $1, 2, '{\"pubkey\": \"two\", \"created_at\": 1}'),
                 ('\\x03', $2, 5, '{\"pubkey\": \"one\", \"created_at\": 1}')",
            &[&alpha_key, &bravo_key],
        )
        .await?;
    // Temporary tables need explicit statistics for the recursive health query.
    connection
        .batch_execute("ANALYZE federations, guardian_health")
        .await?;
    drop(connection);

    let observer = endpoint_test_observer(pool).await?;
    let activity = |summary: &fmo_api_types::FederationSummary| {
        summary
            .last_7d_activity
            .iter()
            .fold((0, Amount::ZERO), |(count, volume), day| {
                (
                    count + day.num_transactions,
                    volume + day.amount_transferred,
                )
            })
    };

    let summary = observer
        .federation_summary(alpha_id)
        .await?
        .expect("an observed federation has a summary");
    assert_eq!(summary.id, alpha_id);
    assert_eq!(summary.name.as_deref(), Some("Alpha"));
    assert_eq!(summary.health, FederationHealth::Online);
    assert_eq!(summary.deposits, Some(Amount::from_msats(4_000)));
    assert_eq!(activity(&summary), (3, Amount::from_msats(3_000)));
    assert_eq!(
        (summary.nostr_votes.count, summary.nostr_votes.avg),
        (2, Some(3.0))
    );
    assert_eq!(summary.successor_id, Some(bravo_id));
    assert_eq!(summary.successor_name.as_deref(), Some("Bravo"));
    assert_eq!(summary.module_kinds, Some(BTreeMap::new()));

    let only = Some(alpha_id);
    assert_eq!(observer.federations(only).await?.len(), 1);
    assert_eq!(observer.get_guardian_health_summary(only).await?.len(), 1);
    assert_eq!(
        super::wallet_assets(&observer.connection().await?, only)
            .await?
            .len(),
        1
    );
    assert_eq!(observer.federations_activity(7, only).await?.len(), 1);
    assert_eq!(observer.federation_ratings(only).await?.len(), 1);

    let unknown = format!("{:064x}", 7).parse::<FederationId>()?;
    assert!(observer.federation_summary(unknown).await?.is_none());

    let listed = observer.list_federation_summaries().await?;
    assert_eq!(listed.len(), 2);
    let bravo_listed = listed
        .iter()
        .find(|summary| summary.id == bravo_id)
        .expect("the list has every federation");
    assert_eq!(bravo_listed.health, FederationHealth::Offline);
    assert_eq!(bravo_listed.deposits, Some(Amount::from_msats(9_000)));
    assert_eq!(activity(bravo_listed), (7, Amount::from_msats(7_000)));
    assert_eq!(bravo_listed.nostr_votes.count, 1);
    assert_eq!(bravo_listed.presumed_shut_down_since, None);
    assert!(listed.iter().all(|summary| summary.module_kinds.is_none()));

    let connection = observer.connection().await?;
    connection
        .execute(
            "DELETE FROM guardian_health_hourly WHERE federation_id = $1",
            &[&bravo_key],
        )
        .await?;
    let reference = connection
        .query_one("SELECT date_trunc('hour', now() AT TIME ZONE 'UTC')", &[])
        .await?
        .get::<_, chrono::NaiveDateTime>(0);
    connection
        .execute(
            "INSERT INTO guardian_health_hourly
             SELECT $1::bytea, 0, $2::timestamp - INTERVAL '40 days', 1
             UNION ALL
             SELECT $1::bytea, 0, hour, 0
             FROM generate_series($2::timestamp - INTERVAL '30 days', $2::timestamp - INTERVAL '1 hour',
                                  INTERVAL '1 hour') AS hour",
            &[&bravo_key, &reference],
        )
        .await?;
    let silent_since = (reference - chrono::TimeDelta::days(40) + chrono::TimeDelta::hours(1))
        .and_utc()
        .timestamp();
    drop(connection);
    let listed = observer.list_federation_summaries().await?;
    let bravo_listed = listed
        .iter()
        .find(|summary| summary.id == bravo_id)
        .expect("the list has every federation");
    assert_eq!(
        bravo_listed.presumed_shut_down_since,
        Some(u64::try_from(silent_since)?),
        "silent since the hour after its last answer, 40 days ago"
    );
    assert_eq!(
        crate::federation::list::group_of(bravo_listed, crate::federation::list::unix_now()),
        crate::federation::list::FederationGroup::ShutDown
    );
    let alpha_listed = listed
        .iter()
        .find(|summary| summary.id == alpha_id)
        .expect("the list has every federation");
    assert_eq!(alpha_listed.presumed_shut_down_since, None);

    let connection = observer.connection().await?;
    connection
        .execute(
            "WITH polls AS (
                 INSERT INTO guardian_health
                 SELECT $1::bytea, now() AT TIME ZONE 'UTC', guardian_id,
                        CASE WHEN guardian_id = 1 THEN '{\"federation\": {\"session_count\": 5}}'::jsonb END
                 FROM generate_series(0, 3) AS guardian_id
                 RETURNING federation_id, guardian_id, time, status
             )
             INSERT INTO guardian_health_hourly
             SELECT federation_id, guardian_id, date_trunc('hour', time), (status IS NOT NULL)::int FROM polls",
            &[&bravo_key],
        )
        .await?;
    drop(connection);
    let listed = observer.list_federation_summaries().await?;
    let bravo_listed = listed
        .iter()
        .find(|summary| summary.id == bravo_id)
        .expect("the list has every federation");
    assert_eq!(bravo_listed.health, FederationHealth::Offline);
    assert_eq!(bravo_listed.presumed_shut_down_since, None);
    assert_eq!(
        crate::federation::list::group_of(bravo_listed, crate::federation::list::unix_now()),
        crate::federation::list::FederationGroup::Offline,
        "one reply of four guardians moves it to offline at once, not to active"
    );
    Ok(())
}

const HOURLY_HEALTH_TABLE: &str = "CREATE TEMP TABLE guardian_health_hourly(
     federation_id BYTEA NOT NULL, guardian_id INTEGER NOT NULL, hour TIMESTAMP NOT NULL,
     online_samples INTEGER NOT NULL, samples INTEGER NOT NULL DEFAULT 60,
     polled_s BIGINT NOT NULL DEFAULT 3600, PRIMARY KEY (federation_id, guardian_id, hour))";

fn utc_time(time: &str) -> anyhow::Result<chrono::NaiveDateTime> {
    Ok(chrono::NaiveDateTime::parse_from_str(
        time,
        "%Y-%m-%d %H:%M",
    )?)
}

fn utc_seconds(time: &str) -> anyhow::Result<u64> {
    Ok(u64::try_from(utc_time(time)?.and_utc().timestamp())?)
}

#[tokio::test]
#[ignore = "requires an isolated FMO_TEST_DATABASE"]
async fn postgres_silence_needs_a_month_of_unanswered_polls() -> anyhow::Result<()> {
    use std::collections::HashMap;

    use fmo_api_types::FederationHealth;

    use crate::federation::guardians::silence;
    use crate::federation::list::{presumed_shut_down_since, Silence, SILENCE_LOOKBACK};

    let pool = crate::runtime::pool(&std::env::var("FMO_TEST_DATABASE")?, 1, false)?;
    let mut connection = pool.get().await?;
    let tx = connection.transaction().await?;
    tx.batch_execute(HOURLY_HEALTH_TABLE).await?;
    let id = |n: u8| format!("{n:064x}").parse::<FederationId>();
    let everyone = [
        id(1)?,
        id(2)?,
        id(3)?,
        id(4)?,
        id(5)?,
        id(6)?,
        id(7)?,
        id(8)?,
    ];
    let [answered, never, _unpolled, watched, replied, mute, ancient, recent] = everyone;
    tx.execute(
        "INSERT INTO guardian_health_hourly VALUES
             ($1, 0, '2026-10-01 08:00', 1), ($1, 0, '2026-10-02 08:00', 0),
             ($1, 1, '2026-09-30 08:00', 0), ($1, 1, '2026-10-03 09:00', 1),
             ($1, 1, '2026-10-04 09:00', 0), ($1, 2, '2026-09-29 08:00', 0),
             ($2, 0, '2026-10-08 09:00', 0), ($2, 1, '2026-10-07 10:00', 0),
             ($2, 1, '2026-11-07 10:00', 0), ($3, 0, '2026-09-01 12:00', 1),
             ($4, 1, '2026-09-20 00:00', 0), ($5, 0, '2024-05-10 08:00', 1)",
        &[
            &answered.consensus_encode_to_vec(),
            &never.consensus_encode_to_vec(),
            &watched.consensus_encode_to_vec(),
            &mute.consensus_encode_to_vec(),
            &ancient.consensus_encode_to_vec(),
        ],
    )
    .await?;
    tx.execute(
        "INSERT INTO guardian_health_hourly
         SELECT federation_id, guardian_id, hour,
                (federation_id = $2 AND guardian_id = 1 AND hour = '2026-11-01 05:00')::int
         FROM UNNEST($1::bytea[]) AS federation_id,
              generate_series(0, 1) AS guardian_id,
              generate_series(TIMESTAMP '2026-10-09 00:00', TIMESTAMP '2026-11-07 23:00',
                              INTERVAL '1 hour') AS hour
         WHERE federation_id <> $3 OR hour >= '2026-10-11 00:00'",
        &[
            &vec![
                watched.consensus_encode_to_vec(),
                replied.consensus_encode_to_vec(),
                mute.consensus_encode_to_vec(),
                ancient.consensus_encode_to_vec(),
                recent.consensus_encode_to_vec(),
            ],
            &replied.consensus_encode_to_vec(),
            &recent.consensus_encode_to_vec(),
        ],
    )
    .await?;
    let now = utc_seconds("2026-11-08 00:30")?;
    let silent = |since: &str, polled_hours: u32| -> anyhow::Result<Silence> {
        Ok(Silence {
            since: utc_seconds(since)?,
            polled_hours,
        })
    };
    let dated = silence(&tx, &everyone, now, SILENCE_LOOKBACK).await?;
    assert_eq!(
        dated,
        HashMap::from([
            (watched, silent("2026-09-01 13:00", 720)?),
            (mute, silent("2026-09-20 00:00", 720)?),
            (ancient, silent("2025-10-09 00:00", 720)?),
            (recent, silent("2026-10-11 00:00", 672)?),
        ])
    );
    let undated = silence(&tx, &everyone, now, Duration::ZERO).await?;
    assert_eq!(
        undated,
        HashMap::from([
            (watched, silent("2026-10-09 00:00", 720)?),
            (mute, silent("2026-10-09 00:00", 720)?),
            (ancient, silent("2026-10-09 00:00", 720)?),
            (recent, silent("2026-10-11 00:00", 672)?),
        ])
    );
    for silences in [dated, undated] {
        let presumed = everyone
            .into_iter()
            .filter(|federation| {
                let silence = silences.get(federation).copied();
                presumed_shut_down_since(None, FederationHealth::Offline, silence, now).is_some()
            })
            .collect::<Vec<_>>();
        assert_eq!(presumed, [watched, mute, ancient]);
    }
    assert!(silence(&tx, &[], now, SILENCE_LOOKBACK).await?.is_empty());
    tx.rollback().await?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires an isolated FMO_TEST_DATABASE"]
async fn postgres_a_presumed_shut_down_ends_with_one_reply_or_a_polling_gap() -> anyhow::Result<()>
{
    use fmo_api_types::FederationHealth;

    use crate::federation::guardians::silence;
    use crate::federation::list::{
        group_for, presumed_shut_down_since, FederationGroup, SILENCE_LOOKBACK,
    };

    let pool = crate::runtime::pool(&std::env::var("FMO_TEST_DATABASE")?, 1, false)?;
    let mut connection = pool.get().await?;
    let tx = connection.transaction().await?;
    tx.batch_execute(HOURLY_HEALTH_TABLE).await?;
    let federation = format!("{:064x}", 1).parse::<FederationId>()?;
    let key = federation.consensus_encode_to_vec();
    let failed_polls = "INSERT INTO guardian_health_hourly
         SELECT $1::bytea, guardian_id, hour, 0
         FROM generate_series(0, 3) AS guardian_id,
              generate_series($2::timestamp, $3::timestamp, INTERVAL '1 hour') AS hour";
    let group_at = |time: &'static str| {
        let tx = &tx;
        async move {
            let now = utc_seconds(time)?;
            let silent = silence(tx, &[federation], now, SILENCE_LOOKBACK).await?;
            let presumed = presumed_shut_down_since(
                None,
                FederationHealth::Offline,
                silent.get(&federation).copied(),
                now,
            );
            anyhow::Ok(group_for(None, FederationHealth::Offline, presumed, now))
        }
    };

    tx.execute(
        failed_polls,
        &[
            &key,
            &utc_time("2026-10-09 00:00")?,
            &utc_time("2026-11-07 23:00")?,
        ],
    )
    .await?;
    assert_eq!(
        group_at("2026-11-08 00:30").await?,
        FederationGroup::ShutDown
    );

    assert_eq!(
        group_at("2026-11-11 00:30").await?,
        FederationGroup::ShutDown,
        "three days without polls leave 90% of the month polled"
    );
    assert_eq!(
        group_at("2026-11-11 01:30").await?,
        FederationGroup::Offline,
        "a longer polling gap ends it although nobody replied"
    );

    tx.execute(
        failed_polls,
        &[
            &key,
            &utc_time("2026-11-12 00:00")?,
            &utc_time("2026-12-08 23:00")?,
        ],
    )
    .await?;
    assert_eq!(
        group_at("2026-12-08 23:30").await?,
        FederationGroup::Offline
    );
    assert_eq!(
        group_at("2026-12-09 00:30").await?,
        FederationGroup::ShutDown,
        "27 days of unanswered polls after the gap presume it again"
    );

    tx.execute(
        "INSERT INTO guardian_health_hourly VALUES ($1, 2, $2, 1)",
        &[&key, &utc_time("2026-12-09 00:00")?],
    )
    .await?;
    assert_eq!(
        group_at("2026-12-09 00:30").await?,
        FederationGroup::Offline,
        "one reply ends it within the same hour, below the quorum that makes it active"
    );
    tx.rollback().await?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires an isolated FMO_TEST_DATABASE"]
async fn postgres_six_hourly_polls_keep_a_federation_presumed_shut_down() -> anyhow::Result<()> {
    use fmo_api_types::FederationHealth;

    use crate::federation::guardians::silence;
    use crate::federation::list::{
        group_for, presumed_shut_down_since, FederationGroup, SILENCE_LOOKBACK,
    };

    let pool = crate::runtime::pool(&std::env::var("FMO_TEST_DATABASE")?, 1, false)?;
    let mut connection = pool.get().await?;
    let tx = connection.transaction().await?;
    tx.batch_execute(HOURLY_HEALTH_TABLE).await?;
    let federation = format!("{:064x}", 1).parse::<FederationId>()?;
    let key = federation.consensus_encode_to_vec();
    tx.execute(
        "INSERT INTO guardian_health_hourly
         SELECT $1::bytea, guardian_id, hour, 0
         FROM generate_series(0, 3) AS guardian_id,
              generate_series(TIMESTAMP '2026-10-09 00:00', TIMESTAMP '2026-11-07 23:00',
                              INTERVAL '1 hour') AS hour",
        &[&key],
    )
    .await?;
    tx.execute(
        "INSERT INTO guardian_health_hourly
         SELECT $1::bytea, guardian_id, poll.hour + drift.lag, 0, 1, 21600
         FROM generate_series(0, 3) AS guardian_id,
              generate_series(TIMESTAMP '2026-11-08 00:00', TIMESTAMP '2026-12-20 12:00',
                              INTERVAL '12 hours') AS poll(hour),
              (VALUES (INTERVAL '0 hours'), (INTERVAL '7 hours')) AS drift(lag)",
        &[&key],
    )
    .await?;
    let silence_at = |time: &'static str| {
        let tx = &tx;
        async move {
            let now = utc_seconds(time)?;
            let silent = silence(tx, &[federation], now, SILENCE_LOOKBACK).await?;
            anyhow::Ok((silent.get(&federation).copied(), now))
        }
    };
    let group_at = |time: &'static str| async move {
        let (silent, now) = silence_at(time).await?;
        let presumed = presumed_shut_down_since(None, FederationHealth::Offline, silent, now);
        anyhow::Ok(group_for(None, FederationHealth::Offline, presumed, now))
    };

    let (silent, _) = silence_at("2026-12-21 00:30").await?;
    assert_eq!(
        silent.map(|silence| silence.polled_hours),
        Some(720),
        "four polls a day stand for all 24 hours, also when one ends just past the hour"
    );
    assert_eq!(
        group_at("2026-12-21 00:30").await?,
        FederationGroup::ShutDown
    );
    assert_eq!(
        group_at("2026-12-24 00:30").await?,
        FederationGroup::ShutDown,
        "three days without polls leave 90% of the month polled"
    );
    assert_eq!(
        group_at("2026-12-24 06:30").await?,
        FederationGroup::Offline,
        "a longer polling gap still ends it"
    );
    tx.rollback().await?;
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn a_failed_session_fetch_is_paced_only_after_a_month_without_a_session() {
    use crate::federation::list::PRESUMED_SHUT_DOWN_AFTER;

    let gate = super::SessionFetchGate::new(10);
    assert_eq!(gate.unanswered_since(), None);

    gate.record(false);
    assert_eq!(
        gate.unanswered_since(),
        Some(tokio::time::Instant::now()),
        "nothing fetched since the start"
    );

    gate.record(true);
    assert_eq!(gate.unanswered_since(), None);
    tokio::time::advance(PRESUMED_SHUT_DOWN_AFTER - Duration::from_secs(1)).await;
    gate.record(false);
    assert_eq!(
        gate.unanswered_since(),
        None,
        "a session arrived within the month"
    );

    tokio::time::advance(Duration::from_secs(1)).await;
    gate.record(false);
    assert_eq!(gate.unanswered_since(), Some(tokio::time::Instant::now()));
}

#[tokio::test]
#[ignore = "requires an isolated FMO_TEST_DATABASE"]
async fn postgres_failed_override_refresh_preserves_the_previous_observation() -> anyhow::Result<()>
{
    let pool = crate::runtime::pool(&std::env::var("FMO_TEST_DATABASE")?, 1, false)?;
    let services = crate::module::Services::new(endpoint_test_observer(pool).await?);
    services.connection().await?.batch_execute("CREATE TEMP TABLE federation_observations(federation_id bytea, kind text, data jsonb, observed_at timestamptz DEFAULT now(), PRIMARY KEY (federation_id, kind))").await?;
    let fed = endpoint_test_config().0;
    let fields = serde_json::json!({"name":"Saved federation"});
    services
        .save_observation(fed, "meta-override", &fields)
        .await?;
    let previous = services
        .observation(fed, "meta-override")
        .await?
        .expect("saved");
    services
        .refresh_meta_override(&Default::default(), fed, "http://invalid.invalid/old.json")
        .await?;
    assert_eq!(
        services.observation(fed, "meta-override").await?,
        Some(previous)
    );
    Ok(())
}

#[tokio::test]
#[ignore = "requires an isolated FMO_TEST_DATABASE"]
async fn postgres_invalid_votes_leave_the_session_transaction_usable() -> anyhow::Result<()> {
    let pool = crate::runtime::pool(&std::env::var("FMO_TEST_DATABASE")?, 1, false)?;
    let mut db = pool.get().await?;
    let tx = db.transaction().await?;
    tx.batch_execute("CREATE TEMP TABLE sessions (federation_id bytea, session_index int, time_vote_ceiling bigint); CREATE TEMP TABLE unix_time_votes (federation_id bytea, session_index int, item_index int, proposer int, time_vote bigint, module_instance_id int, time_vote_ceiling bigint, PRIMARY KEY (federation_id,session_index,item_index)); CREATE TEMP TABLE block_height_votes (federation_id bytea, session_index int, item_index int, proposer int, height_vote int)").await?;
    let at = super::CiPosition {
        federation_id: endpoint_test_config().0,
        session_index: 0,
        item_index: 0,
        peer: 0.into(),
    };
    // Replay years later: 1_700_000_001 is in the past now but was outside
    // this stored session's admission window, and must still be skipped.
    tx.execute(
        "INSERT INTO sessions VALUES ($1, 0, 1700000000)",
        &[&at.federation_id.consensus_encode_to_vec()],
    )
    .await?;
    for time in [0, u64::MAX, 1_700_000_001] {
        assert!(!super::insert_unix_time_vote(&tx, &at, 5, time).await?);
    }
    assert!(!super::insert_block_height_vote(&tx, &at, u32::MAX).await?);
    assert!(super::insert_block_height_vote(&tx, &at, 100).await?);
    assert!(super::insert_unix_time_vote(&tx, &at, 5, 1_700_000_000).await?);
    assert_eq!(
        tx.query_one("SELECT height_vote FROM block_height_votes", &[])
            .await?
            .get::<_, i32>(0),
        100
    );
    assert_eq!(
        tx.query_one("SELECT time_vote FROM unix_time_votes", &[])
            .await?
            .get::<_, i64>(0),
        1_700_000_000
    );
    tx.rollback().await?;
    Ok(())
}

struct LiveBalance;

impl crate::module::ObserverModule for LiveBalance {
    fn kind(&self) -> fedimint_core::core::ModuleKind {
        fedimint_core::core::ModuleKind::from_static_str("walletv2")
    }

    fn decoder(&self) -> fedimint_core::core::Decoder {
        <fedimint_wallet_common::WalletCommonInit as fedimint_core::module::CommonModuleInit>::decoder()
    }

    fn summarize_input(
        &self,
        _input: &fedimint_core::core::DynInput,
    ) -> anyhow::Result<crate::module::InputSummary> {
        anyhow::bail!("not decoded in this test")
    }

    fn summarize_output(
        &self,
        _output: &fedimint_core::core::DynOutput,
    ) -> anyhow::Result<crate::module::OutputSummary> {
        anyhow::bail!("not decoded in this test")
    }

    fn summarize_ci(
        &self,
        _ci: &fedimint_core::core::DynModuleConsensusItem,
    ) -> Option<serde_json::Value> {
        None
    }

    fn reports_assets(&self) -> bool {
        true
    }
}

#[tokio::test]
async fn custody_adds_polled_balances_only_where_history_shows_them() -> anyhow::Result<()> {
    use fedimint_core::config::ClientModuleConfig;
    use fedimint_core::encoding::DynRawFallback;
    use fedimint_core::module::ModuleConsensusVersion;
    use fedimint_core::Amount;

    let pool = crate::runtime::pool("postgresql://127.0.0.1:1/unused", 1, false)?;
    let mut observer = endpoint_test_observer(pool).await?;
    observer.modules = crate::module::ModuleRegistry::new(vec![std::sync::Arc::new(LiveBalance)])?;
    let (_, config, _, _, _) = endpoint_test_config();
    let mut live = config.clone();
    live.modules.insert(
        3,
        ClientModuleConfig {
            kind: fedimint_core::core::ModuleKind::from_static_str("walletv2"),
            version: ModuleConsensusVersion::new(0, 0),
            config: DynRawFallback::Raw {
                module_instance_id: 3,
                raw: Vec::new(),
            },
        },
    );
    let ledger_only = super::Federation {
        federation_id: format!("{:064x}", 1).parse()?,
        config,
    };
    let polled = super::Federation {
        federation_id: format!("{:064x}", 2).parse()?,
        config: live,
    };
    let day = chrono::NaiveDate::from_ymd_opt(2026, 12, 1).expect("valid date");
    let history = BTreeMap::from([(day, Amount::from_msats(400))]);
    let histories = std::collections::HashMap::from([(
        "walletv2".to_owned(),
        std::collections::HashMap::from([(polled.federation_id, history.clone())]),
    )]);
    let none = std::collections::HashMap::new();

    assert_eq!(observer.polled_balances(&ledger_only, &histories), None);
    assert_eq!(observer.polled_balances(&polled, &histories), Some(history));
    assert_eq!(
        observer.polled_balances(&polled, &none),
        Some(BTreeMap::new()),
        "a live-polled balance without history is unknown on every day"
    );

    observer.modules = crate::module::ModuleRegistry::new(Vec::new())?;
    assert_eq!(
        observer.polled_balances(&polled, &none),
        Some(BTreeMap::new()),
        "a configured Wallet v2 without its module in this build is still unknown"
    );
    let legacy =
        std::collections::HashMap::from([(polled.federation_id, Some(Amount::from_msats(300)))]);
    assert_eq!(
        observer.combined_assets(&polled, &legacy, &std::collections::HashMap::new())?,
        None,
        "the live sample must not report the ledger subtotal as the whole balance"
    );
    Ok(())
}

#[tokio::test]
#[ignore = "requires an isolated FMO_TEST_DATABASE"]
async fn postgres_a_negative_ledger_balance_is_unknown_without_failing_the_others(
) -> anyhow::Result<()> {
    use fedimint_core::Amount;

    use crate::federation::list;

    let pool = crate::runtime::pool(&std::env::var("FMO_TEST_DATABASE")?, 1, false)?;
    let connection = pool.get().await?;
    connection
        .batch_execute(
            "CREATE TEMP TABLE federation_totals(
                 federation_id BYTEA NOT NULL, wallet_in_msat BIGINT NOT NULL, wallet_out_msat BIGINT NOT NULL);
             CREATE TEMP TABLE transaction_inputs(federation_id BYTEA, kind TEXT, amount_msat BIGINT);
             CREATE TEMP TABLE transaction_outputs(federation_id BYTEA, kind TEXT, amount_msat BIGINT);",
        )
        .await?;
    let (_, config, _, _, _) = endpoint_test_config();
    let healthy = super::Federation {
        federation_id: format!("{:064x}", 1).parse()?,
        config: config.clone(),
    };
    let invalid = super::Federation {
        federation_id: format!("{:064x}", 2).parse()?,
        config,
    };
    connection
        .execute(
            "INSERT INTO federation_totals VALUES ($1, 900, 200), ($2, 100, 400)",
            &[
                &healthy.federation_id.consensus_encode_to_vec(),
                &invalid.federation_id.consensus_encode_to_vec(),
            ],
        )
        .await?;
    drop(connection);
    let observer = endpoint_test_observer(pool).await?;

    let legacy = super::wallet_assets(&observer.connection().await?, None).await?;
    assert_eq!(
        legacy,
        std::collections::HashMap::from([
            (healthy.federation_id, Some(Amount::from_msats(700))),
            (invalid.federation_id, None),
        ])
    );
    let snapshots = std::collections::HashMap::new();
    let rows = [&healthy, &invalid]
        .into_iter()
        .map(|federation| {
            Ok((
                list::FederationGroup::Active,
                observer.combined_assets(federation, &legacy, &snapshots)?,
            ))
        })
        .collect::<anyhow::Result<Vec<_>>>()?;
    assert_eq!(
        list::active_assets(rows)?,
        list::ActiveAssets {
            held: Amount::from_msats(700),
            reporting: 1,
            unknown: 1,
        }
    );
    Ok(())
}

/// One federation with a complete ledger and one whose only unresolved wallet
/// amount is in a session before the custody window; both close a session on
/// `active_day`.
async fn custody_coverage_fixture(
    pool: &deadpool_postgres::Pool,
    active_day: chrono::NaiveDate,
    health_at: chrono::NaiveDateTime,
) -> anyhow::Result<()> {
    let complete = summary_test_config("wss://complete.example.com", None);
    let pending = summary_test_config("wss://pending.example.com", None);
    let complete_key = complete
        .global
        .calculate_federation_id()
        .consensus_encode_to_vec();
    let pending_key = pending
        .global
        .calculate_federation_id()
        .consensus_encode_to_vec();
    let before_window = active_day - chrono::Days::new(120);
    let connection = pool.get().await?;
    connection
        .batch_execute(
            "CREATE TEMP TABLE federations(federation_id BYTEA NOT NULL, config BYTEA NOT NULL);
             CREATE TEMP TABLE federation_observations(
                 federation_id BYTEA NOT NULL, kind TEXT NOT NULL, data JSONB NOT NULL,
                 observed_at TIMESTAMPTZ NOT NULL DEFAULT now());
             CREATE TEMP TABLE session_time_repairs(block_height INTEGER, attempted_at TIMESTAMPTZ);
             CREATE TEMP TABLE federation_totals(
                 federation_id BYTEA NOT NULL, wallet_in_msat BIGINT NOT NULL, wallet_out_msat BIGINT NOT NULL);
             CREATE TEMP TABLE sessions(federation_id BYTEA NOT NULL, session_index INTEGER NOT NULL);
             CREATE TEMP TABLE federation_session_counts(
                 federation_id BYTEA PRIMARY KEY, session_count BIGINT NOT NULL);
             CREATE TEMP TABLE guardian_health(
                 federation_id BYTEA NOT NULL, time TIMESTAMP NOT NULL, guardian_id INTEGER NOT NULL, status JSONB);
             CREATE TEMP TABLE transactions(federation_id BYTEA, txid BYTEA, session_index INTEGER);
             CREATE TEMP TABLE transaction_inputs(federation_id BYTEA, txid BYTEA, kind TEXT, amount_msat BIGINT);
             CREATE TEMP TABLE transaction_outputs(federation_id BYTEA, txid BYTEA, kind TEXT, amount_msat BIGINT);
             CREATE TEMP TABLE session_times(
                 federation_id BYTEA, session_index INTEGER, estimated_session_timestamp TIMESTAMP);
             CREATE TEMP TABLE observer_daily_custody(
                 day DATE PRIMARY KEY, observed_at TIMESTAMPTZ NOT NULL, assets_msat BIGINT NOT NULL,
                 reporting BIGINT NOT NULL, unknown BIGINT NOT NULL, observed_federations BIGINT,
                 estimated BOOLEAN NOT NULL DEFAULT false);",
        )
        .await?;
    connection
        .execute(
            "INSERT INTO federations VALUES ($1, $2), ($3, $4)",
            &[
                &complete_key,
                &complete.consensus_encode_to_vec(),
                &pending_key,
                &pending.consensus_encode_to_vec(),
            ],
        )
        .await?;
    connection
        .execute(
            "INSERT INTO federation_totals VALUES ($1, 900, 200), ($2, 500, 0)",
            &[&complete_key, &pending_key],
        )
        .await?;
    connection
        .execute(
            "INSERT INTO sessions VALUES ($1, 0), ($2, 0), ($2, 1)",
            &[&complete_key, &pending_key],
        )
        .await?;
    connection
        .execute(
            "INSERT INTO federation_session_counts VALUES ($1, 1), ($2, 2)",
            &[&complete_key, &pending_key],
        )
        .await?;
    connection
        .execute(
            "INSERT INTO guardian_health VALUES
                 ($1, $3, 0, '{\"federation\": {\"session_count\": 1}}'),
                 ($2, $3, 0, '{\"federation\": {\"session_count\": 2}}')",
            &[&complete_key, &pending_key, &health_at],
        )
        .await?;
    connection
        .execute(
            "INSERT INTO session_times VALUES
                 ($1, 0, $3::date + TIME '12:00'),
                 ($2, 0, $4::date + TIME '12:00'), ($2, 1, $3::date + TIME '12:00')",
            &[&complete_key, &pending_key, &active_day, &before_window],
        )
        .await?;
    connection
        .execute(
            "INSERT INTO transactions VALUES ($1, '\\x01', 0)",
            &[&pending_key],
        )
        .await?;
    connection
        .execute(
            "INSERT INTO transaction_inputs VALUES ($1, '\\x01', 'wallet', NULL)",
            &[&pending_key],
        )
        .await?;
    connection
        .batch_execute("ANALYZE federations, guardian_health, sessions, federation_session_counts")
        .await?;
    Ok(())
}

async fn set_reported_sessions(
    pool: &deadpool_postgres::Pool,
    federation_key: &Vec<u8>,
    reported: i64,
) -> anyhow::Result<()> {
    pool.get()
        .await?
        .execute(
            "UPDATE guardian_health
             SET status = jsonb_build_object('federation', jsonb_build_object('session_count', $2::bigint))
             WHERE federation_id = $1",
            &[federation_key, &reported],
        )
        .await?;
    Ok(())
}

async fn stored_custody(
    pool: &deadpool_postgres::Pool,
) -> anyhow::Result<Vec<(chrono::NaiveDate, i64, i64, i64, bool)>> {
    Ok(pool
        .get()
        .await?
        .query(
            "SELECT day, assets_msat, reporting, unknown, estimated FROM observer_daily_custody ORDER BY day",
            &[],
        )
        .await?
        .iter()
        .map(|row| (row.get(0), row.get(1), row.get(2), row.get(3), row.get(4)))
        .collect())
}

#[tokio::test]
#[ignore = "requires an isolated FMO_TEST_DATABASE"]
async fn postgres_custody_estimates_leave_out_a_ledger_unresolved_before_the_window(
) -> anyhow::Result<()> {
    let pool = crate::runtime::pool(&std::env::var("FMO_TEST_DATABASE")?, 1, false)?;
    let today = chrono::NaiveDate::from_ymd_opt(2026, 12, 10).expect("valid date");
    let yesterday = today.pred_opt().expect("valid date");
    let health_at = today.and_hms_opt(12, 0, 0).expect("valid time");
    custody_coverage_fixture(&pool, yesterday, health_at).await?;
    let observer = endpoint_test_observer(pool.clone()).await?;

    observer.estimate_custody(today).await?;
    assert_eq!(
        stored_custody(&pool).await?,
        [(yesterday, 700, 1, 1, true)],
        "only the complete ledger is rolled back; the other federation is unknown"
    );
    Ok(())
}

#[tokio::test]
#[ignore = "requires an isolated FMO_TEST_DATABASE"]
async fn postgres_custody_samples_count_an_unresolved_ledger_as_unknown() -> anyhow::Result<()> {
    use fmo_api_types::FederationHealth;

    let pool = crate::runtime::pool(&std::env::var("FMO_TEST_DATABASE")?, 1, false)?;
    let now = chrono::Utc::now();
    custody_coverage_fixture(&pool, now.date_naive(), now.naive_utc()).await?;
    let observer = endpoint_test_observer(pool.clone()).await?;
    let health = observer
        .list_federations()
        .await?
        .into_iter()
        .map(|federation| (federation.federation_id, FederationHealth::Online))
        .collect();

    let observed_at = observer.record_custody_sample(&health).await?;
    assert_eq!(
        stored_custody(&pool).await?,
        [(observed_at.date_naive(), 700, 1, 1, false)],
        "the sample holds only the complete ledger's balance"
    );
    Ok(())
}

#[tokio::test]
#[ignore = "requires an isolated FMO_TEST_DATABASE"]
async fn postgres_custody_samples_count_a_lagging_federation_as_unknown() -> anyhow::Result<()> {
    use fedimint_core::Amount;
    use fmo_api_types::FederationHealth;

    use crate::federation::list::ActiveAssets;

    let pool = crate::runtime::pool(&std::env::var("FMO_TEST_DATABASE")?, 1, false)?;
    let caught_up = summary_test_config("wss://caught-up.example.com", None);
    let lagging_partial = summary_test_config("wss://lagging-partial.example.com", None);
    let lagging_empty = summary_test_config("wss://lagging-empty.example.com", None);
    let caught_up_id = caught_up.global.calculate_federation_id();
    let lagging_partial_id = lagging_partial.global.calculate_federation_id();
    let lagging_empty_id = lagging_empty.global.calculate_federation_id();
    let caught_up_key = caught_up_id.consensus_encode_to_vec();
    let lagging_partial_key = lagging_partial_id.consensus_encode_to_vec();
    let lagging_empty_key = lagging_empty_id.consensus_encode_to_vec();

    let connection = pool.get().await?;
    connection
        .batch_execute(
            "CREATE TEMP TABLE federations(federation_id BYTEA NOT NULL, config BYTEA NOT NULL);
             CREATE TEMP TABLE federation_observations(
                 federation_id BYTEA NOT NULL, kind TEXT NOT NULL, data JSONB NOT NULL,
                 observed_at TIMESTAMPTZ NOT NULL DEFAULT now());
             CREATE TEMP TABLE session_time_repairs(block_height INTEGER, attempted_at TIMESTAMPTZ);
             CREATE TEMP TABLE federation_totals(
                 federation_id BYTEA NOT NULL, wallet_in_msat BIGINT NOT NULL, wallet_out_msat BIGINT NOT NULL);
             CREATE TEMP TABLE sessions(federation_id BYTEA NOT NULL, session_index INTEGER NOT NULL);
             CREATE TEMP TABLE federation_session_counts(
                 federation_id BYTEA PRIMARY KEY, session_count BIGINT NOT NULL);
             CREATE TEMP TABLE guardian_health(
                 federation_id BYTEA NOT NULL, time TIMESTAMP NOT NULL, guardian_id INTEGER NOT NULL, status JSONB);
             CREATE TEMP TABLE transactions(federation_id BYTEA, txid BYTEA, session_index INTEGER);
             CREATE TEMP TABLE transaction_inputs(federation_id BYTEA, txid BYTEA, kind TEXT, amount_msat BIGINT);
             CREATE TEMP TABLE transaction_outputs(federation_id BYTEA, txid BYTEA, kind TEXT, amount_msat BIGINT);
             CREATE TEMP TABLE observer_daily_custody(
                 day DATE PRIMARY KEY, observed_at TIMESTAMPTZ NOT NULL, assets_msat BIGINT NOT NULL,
                 reporting BIGINT NOT NULL, unknown BIGINT NOT NULL, observed_federations BIGINT,
                 estimated BOOLEAN NOT NULL DEFAULT false);",
        )
        .await?;
    connection
        .execute(
            "INSERT INTO federations VALUES ($1, $2), ($3, $4), ($5, $6)",
            &[
                &caught_up_key,
                &caught_up.consensus_encode_to_vec(),
                &lagging_partial_key,
                &lagging_partial.consensus_encode_to_vec(),
                &lagging_empty_key,
                &lagging_empty.consensus_encode_to_vec(),
            ],
        )
        .await?;
    connection
        .execute(
            "INSERT INTO federation_totals VALUES ($1, 900, 200), ($2, 500, 0)",
            &[&caught_up_key, &lagging_partial_key],
        )
        .await?;
    connection
        .execute(
            "INSERT INTO sessions VALUES ($1, 0), ($2, 0)",
            &[&caught_up_key, &lagging_partial_key],
        )
        .await?;
    connection
        .execute(
            "INSERT INTO federation_session_counts VALUES ($1, 1), ($2, 1)",
            &[&caught_up_key, &lagging_partial_key],
        )
        .await?;
    connection
        .execute(
            "INSERT INTO guardian_health VALUES
                 ($1, now() AT TIME ZONE 'UTC', 0, '{\"federation\": {\"session_count\": 1}}'),
                 ($2, now() AT TIME ZONE 'UTC', 0, '{\"federation\": {\"session_count\": 10}}'),
                 ($3, now() AT TIME ZONE 'UTC', 0, '{\"federation\": {\"session_count\": 10}}')",
            &[&caught_up_key, &lagging_partial_key, &lagging_empty_key],
        )
        .await?;
    connection
        .batch_execute("ANALYZE federations, guardian_health, sessions, federation_session_counts")
        .await?;
    drop(connection);

    let observer = endpoint_test_observer(pool.clone()).await?;
    let all_online = BTreeMap::from([
        (caught_up_id, FederationHealth::Online),
        (lagging_partial_id, FederationHealth::Online),
        (lagging_empty_id, FederationHealth::Online),
    ]);
    assert_eq!(
        observer.active_assets(&all_online).await?,
        ActiveAssets {
            held: Amount::from_msats(700),
            reporting: 1,
            unknown: 2,
        }
    );

    let observed_at = observer.record_custody_sample(&all_online).await?;
    assert_eq!(
        stored_custody(&pool).await?,
        [(observed_at.date_naive(), 700, 1, 2, false)],
        "only the caught-up federation contributes to the persisted sample"
    );

    pool.get()
        .await?
        .execute("DELETE FROM observer_daily_custody", &[])
        .await?;
    let only_lagging_online = BTreeMap::from([
        (caught_up_id, FederationHealth::Offline),
        (lagging_partial_id, FederationHealth::Online),
        (lagging_empty_id, FederationHealth::Online),
    ]);
    observer.record_custody_sample(&only_lagging_online).await?;
    assert!(
        stored_custody(&pool).await?.is_empty(),
        "a sample with only lagging active federations must not persist zero or partial assets"
    );

    let only_empty_online = BTreeMap::from([
        (caught_up_id, FederationHealth::Offline),
        (lagging_partial_id, FederationHealth::Offline),
        (lagging_empty_id, FederationHealth::Online),
    ]);
    set_reported_sessions(&pool, &lagging_empty_key, 1).await?;
    assert_eq!(
        observer.active_assets(&only_empty_online).await?,
        ActiveAssets {
            held: Amount::ZERO,
            reporting: 0,
            unknown: 1,
        },
        "no stored session against one reported"
    );
    observer.record_custody_sample(&only_empty_online).await?;
    assert!(
        stored_custody(&pool).await?.is_empty(),
        "a federation without its first session must not persist a zero"
    );
    set_reported_sessions(&pool, &lagging_empty_key, 0).await?;
    assert_eq!(
        observer.active_assets(&only_empty_online).await?,
        ActiveAssets {
            held: Amount::ZERO,
            reporting: 1,
            unknown: 0,
        },
        "no stored session against none reported"
    );

    pool.get()
        .await?
        .batch_execute(
            "CREATE TEMP TABLE guardian_health_hourly(
                 federation_id BYTEA NOT NULL, guardian_id INTEGER NOT NULL,
                 hour TIMESTAMP NOT NULL, online_samples INTEGER NOT NULL,
                 samples INTEGER NOT NULL DEFAULT 60, polled_s BIGINT NOT NULL DEFAULT 3600);
             INSERT INTO guardian_health_hourly
                 SELECT federation_id, guardian_id, date_trunc('hour', time), 1 FROM guardian_health;",
        )
        .await?;
    let balance = Some(Amount::from_msats(500));
    for (reported, online, offline) in [(1, balance, balance), (2, balance, None), (3, None, None)]
    {
        set_reported_sessions(&pool, &lagging_partial_key, reported).await?;
        let connection = observer.connection().await?;
        let federations = super::query_federations(&connection, Some(lagging_partial_id)).await?;
        for (health, expected) in [
            (None, online),
            (Some(FederationHealth::Online), online),
            (Some(FederationHealth::Offline), offline),
        ] {
            let summary = health.map(|health| BTreeMap::from([(lagging_partial_id, health)]));
            let covered = super::covered_wallet_assets(
                &connection,
                &federations,
                Some(lagging_partial_id),
                summary.as_ref(),
            )
            .await?;
            assert_eq!(
                covered.get(&lagging_partial_id),
                Some(&expected),
                "one stored session against {reported} reported, health {health:?}"
            );
        }
    }
    Ok(())
}

#[tokio::test]
#[ignore = "requires an isolated FMO_TEST_DATABASE"]
async fn postgres_custody_estimates_count_a_lagging_federation_as_unknown() -> anyhow::Result<()> {
    let pool = crate::runtime::pool(&std::env::var("FMO_TEST_DATABASE")?, 1, false)?;
    let today = chrono::NaiveDate::from_ymd_opt(2026, 12, 10).expect("valid date");
    let yesterday = today.pred_opt().expect("valid date");
    let two_days_ago = yesterday.pred_opt().expect("valid date");
    let health_at = today.and_hms_opt(12, 0, 0).expect("valid time");

    let caught_up = summary_test_config("wss://caught-up.example.com", None);
    let lagging = summary_test_config("wss://lagging.example.com", None);
    let unconfirmed = summary_test_config("wss://unconfirmed.example.com", None);
    let caught_up_key = caught_up
        .global
        .calculate_federation_id()
        .consensus_encode_to_vec();
    let lagging_key = lagging
        .global
        .calculate_federation_id()
        .consensus_encode_to_vec();
    let unconfirmed_key = unconfirmed
        .global
        .calculate_federation_id()
        .consensus_encode_to_vec();

    let connection = pool.get().await?;
    connection
        .batch_execute(
            "CREATE TEMP TABLE federations(federation_id BYTEA NOT NULL, config BYTEA NOT NULL);
             CREATE TEMP TABLE federation_observations(
                 federation_id BYTEA NOT NULL, kind TEXT NOT NULL, data JSONB NOT NULL,
                 observed_at TIMESTAMPTZ NOT NULL DEFAULT now());
             CREATE TEMP TABLE session_time_repairs(block_height INTEGER, attempted_at TIMESTAMPTZ);
             CREATE TEMP TABLE federation_totals(
                 federation_id BYTEA NOT NULL, wallet_in_msat BIGINT NOT NULL, wallet_out_msat BIGINT NOT NULL);
             CREATE TEMP TABLE sessions(federation_id BYTEA NOT NULL, session_index INTEGER NOT NULL);
             CREATE TEMP TABLE federation_session_counts(
                 federation_id BYTEA PRIMARY KEY, session_count BIGINT NOT NULL);
             CREATE TEMP TABLE guardian_health(
                 federation_id BYTEA NOT NULL, time TIMESTAMP NOT NULL, guardian_id INTEGER NOT NULL, status JSONB);
             CREATE TEMP TABLE transactions(federation_id BYTEA, txid BYTEA, session_index INTEGER);
             CREATE TEMP TABLE transaction_inputs(federation_id BYTEA, txid BYTEA, kind TEXT, amount_msat BIGINT);
             CREATE TEMP TABLE transaction_outputs(federation_id BYTEA, txid BYTEA, kind TEXT, amount_msat BIGINT);
             CREATE TEMP TABLE session_times(
                 federation_id BYTEA, session_index INTEGER, estimated_session_timestamp TIMESTAMP);
             CREATE TEMP TABLE observer_daily_custody(
                 day DATE PRIMARY KEY, observed_at TIMESTAMPTZ NOT NULL, assets_msat BIGINT NOT NULL,
                 reporting BIGINT NOT NULL, unknown BIGINT NOT NULL, observed_federations BIGINT,
                 estimated BOOLEAN NOT NULL DEFAULT false);",
        )
        .await?;
    connection
        .execute(
            "INSERT INTO federations VALUES ($1, $2), ($3, $4), ($5, $6)",
            &[
                &caught_up_key,
                &caught_up.consensus_encode_to_vec(),
                &lagging_key,
                &lagging.consensus_encode_to_vec(),
                &unconfirmed_key,
                &unconfirmed.consensus_encode_to_vec(),
            ],
        )
        .await?;
    connection
        .execute(
            "INSERT INTO federation_totals VALUES ($1, 900, 200), ($2, 600, 100), ($3, 300, 0)",
            &[&caught_up_key, &lagging_key, &unconfirmed_key],
        )
        .await?;
    connection
        .execute(
            "INSERT INTO sessions VALUES ($1, 0), ($1, 1), ($2, 0), ($2, 1), ($3, 0)",
            &[&caught_up_key, &lagging_key, &unconfirmed_key],
        )
        .await?;
    connection
        .execute(
            "INSERT INTO federation_session_counts VALUES ($1, 2), ($2, 2), ($3, 1)",
            &[&caught_up_key, &lagging_key, &unconfirmed_key],
        )
        .await?;
    connection
        .execute(
            "INSERT INTO session_times VALUES
                 ($1, 0, $4::date + TIME '12:00'), ($1, 1, $5::date + TIME '12:00'),
                 ($2, 0, $4::date + TIME '12:00'), ($2, 1, $5::date + TIME '12:00'),
                 ($3, 0, $5::date + TIME '12:00')",
            &[
                &caught_up_key,
                &lagging_key,
                &unconfirmed_key,
                &two_days_ago,
                &yesterday,
            ],
        )
        .await?;
    connection
        .execute(
            "INSERT INTO transactions VALUES ($1, '\\x01', 1)",
            &[&lagging_key],
        )
        .await?;
    connection
        .execute(
            "INSERT INTO transaction_outputs VALUES ($1, '\\x01', 'wallet', 100)",
            &[&lagging_key],
        )
        .await?;
    connection
        .execute(
            "INSERT INTO guardian_health VALUES
                 ($1, $3, 0, '{\"federation\": {\"session_count\": 2}}'),
                 ($2, $3, 0, '{\"federation\": {\"session_count\": 10}}')",
            &[&caught_up_key, &lagging_key, &health_at],
        )
        .await?;
    connection
        .batch_execute("ANALYZE federations, guardian_health, sessions, federation_session_counts")
        .await?;
    drop(connection);

    let observer = endpoint_test_observer(pool.clone()).await?;
    observer.estimate_custody(today).await?;
    assert_eq!(
        stored_custody(&pool).await?,
        [
            (two_days_ago, 1_300, 2, 0, true),
            (yesterday, 700, 1, 2, true),
        ],
        "earlier covered days roll back cleanly, while yesterday counts only the caught-up peer"
    );
    Ok(())
}

#[tokio::test]
async fn only_the_next_session_is_fetched_while_fetches_fail() {
    use futures::FutureExt;

    let gate = super::SessionFetchGate::new(10);
    gate.report_session_count(20);
    assert!(gate.wait_turn(12).now_or_never().is_some());

    gate.record(false);
    assert!(gate.wait_turn(10).now_or_never().is_some());
    let mut later = Box::pin(gate.wait_turn(12));
    assert!((&mut later).now_or_never().is_none());

    gate.stored(10);
    assert!(gate.wait_turn(11).now_or_never().is_some());
    assert!((&mut later).now_or_never().is_none());

    gate.record(true);
    assert!(later.now_or_never().is_some());
}

#[tokio::test]
async fn only_sessions_the_guardians_closed_are_fetched_ahead() {
    use futures::FutureExt;

    let gate = super::SessionFetchGate::new(10);
    assert_eq!(gate.session_count_needed(None).now_or_never(), Some(10));
    assert!(
        gate.session_count_needed(Some(10)).now_or_never().is_none(),
        "one session is only asked about once"
    );
    assert!(
        gate.wait_turn(10).now_or_never().is_some(),
        "the next session always asks"
    );
    let mut ahead = Box::pin(gate.wait_turn(12));
    assert!(
        (&mut ahead).now_or_never().is_none(),
        "no session is known closed yet"
    );

    gate.report_session_count(13);
    assert!(gate.session_count_needed(None).now_or_never().is_none());
    assert!(ahead.now_or_never().is_some());
    assert!(
        gate.wait_turn(13).now_or_never().is_none(),
        "the open session waits until it is next"
    );

    gate.report_session_count(11);
    assert!(
        gate.wait_turn(12).now_or_never().is_some(),
        "a lower count never takes back a closed session"
    );

    gate.stored(12);
    assert_eq!(gate.session_count_needed(Some(10)).now_or_never(), Some(13));
    assert!(gate.wait_turn(13).now_or_never().is_some());
    assert!(gate.wait_turn(14).now_or_never().is_none());
}

#[test]
fn the_session_count_is_what_a_threshold_of_guardians_closed() {
    use super::answerable_session_count;

    assert_eq!(answerable_session_count(vec![10, 12, 11, 12], 4), Some(11));
    assert_eq!(
        answerable_session_count(vec![12, 9, 12], 4),
        Some(9),
        "a guardian that is down leaves the lagging one deciding"
    );
    assert_eq!(
        answerable_session_count(vec![u64::MAX, 12, 12, 11], 4),
        Some(12),
        "one guardian alone cannot raise the count"
    );
    assert_eq!(
        answerable_session_count(vec![12, 12], 4),
        None,
        "fewer answers than the threshold give no count"
    );
    assert_eq!(answerable_session_count(vec![5], 1), Some(5));
    assert_eq!(answerable_session_count(vec![7, 3, 7], 3), Some(3));
    assert_eq!(answerable_session_count(vec![], 0), None);
}

struct FakeGuardians {
    gate: super::SessionFetchGate,
    counts: [Option<(Duration, u64)>; 4],
    closed: u64,
    count_requests: std::sync::Mutex<Vec<PeerId>>,
    fetched: std::sync::Mutex<Vec<u64>>,
    stored: std::sync::Mutex<Vec<u64>>,
}

impl FakeGuardians {
    fn new(next_session: u64, closed: u64, counts: [Option<(Duration, u64)>; 4]) -> Self {
        Self {
            gate: super::SessionFetchGate::new(next_session),
            counts,
            closed,
            count_requests: Default::default(),
            fetched: Default::default(),
            stored: Default::default(),
        }
    }

    async fn sync(&self) -> anyhow::Result<()> {
        let sessions = futures::stream::iter(self.gate.next_to_store()..)
            .map(|session_index| async move {
                self.gate.wait_turn(session_index).await;
                self.fetched.lock().unwrap().push(session_index);
                if session_index >= self.closed {
                    std::future::pending::<()>().await;
                }
                tokio::time::sleep(FETCH).await;
                (session_index, ())
            })
            .buffered(super::MAX_SESSION_FETCHES);
        super::sync_sessions(
            &self.gate,
            &(0..4).map(PeerId::from).collect::<Vec<_>>(),
            |peer_id| {
                self.count_requests.lock().unwrap().push(peer_id);
                let answer = self.counts[peer_id.to_usize()];
                async move {
                    let Some((delay, count)) = answer else {
                        return std::future::pending().await;
                    };
                    tokio::time::sleep(delay).await;
                    Ok(count)
                }
            },
            sessions,
            |session_index, ()| async move {
                self.stored.lock().unwrap().push(session_index);
                Ok(())
            },
        )
        .await
    }

    fn fetched(&self) -> Vec<u64> {
        self.fetched.lock().unwrap().clone()
    }

    fn stored(&self) -> Vec<u64> {
        self.stored.lock().unwrap().clone()
    }

    fn count_requests(&self, peer_id: u16) -> usize {
        let requests = self.count_requests.lock().unwrap();
        requests
            .iter()
            .filter(|&&asked| asked == PeerId::from(peer_id))
            .count()
    }
}

const PROMPT: Duration = Duration::from_millis(10);
const FETCH: Duration = Duration::from_millis(100);

#[tokio::test(start_paused = true)]
async fn a_ready_session_is_stored_while_a_session_count_is_pending() {
    let guardians = FakeGuardians::new(
        10,
        11,
        [
            Some((PROMPT, 11)),
            Some((PROMPT, 11)),
            Some((PROMPT, 10)),
            None,
        ],
    );
    let mut sync = Box::pin(guardians.sync());

    assert!(tokio::time::timeout(Duration::from_secs(1), &mut sync)
        .await
        .is_err());
    assert_eq!(guardians.stored(), [10]);
    assert_eq!(
        guardians.fetched(),
        [10, 11],
        "sessions no threshold closed are not asked for ahead"
    );
    assert_eq!(guardians.count_requests(0), 2);
    assert_eq!(
        guardians.count_requests(3),
        1,
        "a hanging guardian has one request open"
    );
}

#[tokio::test(start_paused = true)]
async fn a_later_session_count_widens_the_fetch_window() {
    let late = Duration::from_secs(5);
    let guardians = FakeGuardians::new(
        100,
        100,
        [
            Some((PROMPT, 10_000)),
            Some((PROMPT, 10_000)),
            Some((PROMPT, 102)),
            Some((late, 10_000)),
        ],
    );
    let mut sync = Box::pin(guardians.sync());

    assert!(tokio::time::timeout(Duration::from_secs(1), &mut sync)
        .await
        .is_err());
    assert_eq!(
        guardians.fetched(),
        [100, 101],
        "the first counts are used before the late one"
    );

    assert!(tokio::time::timeout(late, &mut sync).await.is_err());
    let window = 100..100 + super::MAX_SESSION_FETCHES as u64;
    assert_eq!(guardians.fetched(), window.collect::<Vec<_>>());
    assert_eq!(guardians.count_requests(3), 1);
}

#[tokio::test(start_paused = true)]
async fn a_late_session_count_still_helps_once_its_session_is_stored() {
    let late = Duration::from_secs(5);
    let guardians = FakeGuardians::new(
        100,
        101,
        [
            Some((PROMPT, 10_000)),
            Some((PROMPT, 10_000)),
            Some((PROMPT, 101)),
            Some((late, 10_000)),
        ],
    );
    let mut sync = Box::pin(guardians.sync());

    assert!(tokio::time::timeout(Duration::from_secs(1), &mut sync)
        .await
        .is_err());
    assert_eq!(guardians.stored(), [100]);
    assert_eq!(guardians.fetched(), [100, 101]);

    assert!(tokio::time::timeout(late, &mut sync).await.is_err());
    let asked_ahead = 100..101 + super::MAX_SESSION_FETCHES as u64;
    assert_eq!(guardians.fetched(), asked_ahead.collect::<Vec<_>>());
    assert_eq!(guardians.count_requests(3), 1);
}

#[tokio::test(start_paused = true)]
async fn a_guardian_whose_session_count_timed_out_is_asked_again_for_the_next_session() {
    let guardians = FakeGuardians::new(10, 10, [Some((PROMPT, 10)), None, None, None]);
    let mut sync = Box::pin(guardians.sync());

    let timed_out = super::SESSION_COUNT_TIMEOUT + Duration::from_secs(1);
    assert!(tokio::time::timeout(timed_out, &mut sync).await.is_err());
    assert_eq!(
        guardians.count_requests(3),
        1,
        "nobody is asked again before a session is stored"
    );

    guardians.gate.stored(10);
    assert!(tokio::time::timeout(PROMPT, &mut sync).await.is_err());
    assert_eq!(guardians.count_requests(0), 2);
    assert_eq!(guardians.count_requests(3), 2);
}

#[tokio::test(start_paused = true)]
async fn a_failed_store_ends_the_sync_while_a_session_count_is_pending() {
    let gate = super::SessionFetchGate::new(10);
    let guardians = [PeerId::from(0)];
    let sync = super::sync_sessions(
        &gate,
        &guardians,
        |_| std::future::pending(),
        futures::stream::iter([(10, ())]),
        |_, ()| async { anyhow::bail!("database is down") },
    );

    let result = tokio::time::timeout(Duration::from_secs(1), sync).await;
    assert!(result.expect("the sync ends").is_err());
    assert_eq!(gate.next_to_store(), 10);
}
