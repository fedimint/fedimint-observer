use axum::http::StatusCode;
use axum::response::IntoResponse;
use chrono::{DateTime, Utc};
use fedimint_core::encoding::Encodable;
use serde_json::{json, Value};
use tokio_postgres::{Client, NoTls};

use super::{read_seat_movements, record_seat_bindings};
use crate::manifold::collector::MIGRATIONS;
use crate::manifold::seat_bindings::tests::{config, signed_directory};
use crate::manifold::seat_bindings::{verify_for_federation, FederationSeats};
use crate::manifold::SEAT_BINDINGS_OBSERVATION;
use crate::pagination::Page;

#[tokio::test]
#[ignore = "requires an isolated FMO_MANIFOLD_TEST_DATABASE"]
async fn postgres_manifold_seat_movements_follow_verified_observations() -> anyhow::Result<()> {
    let database = std::env::var("FMO_MANIFOLD_TEST_DATABASE")?;
    let (mut client, connection) = tokio_postgres::connect(&database, NoTls).await?;
    let driver = tokio::spawn(connection);
    let schema = format!("fmo_test_manifold_seats_{}", std::process::id());
    let setup = client.transaction().await?;
    setup
        .batch_execute(&format!(
            "CREATE SCHEMA {schema};
             CREATE SCHEMA fmo_manifold;
             SET search_path TO fmo_manifold, {schema};
             CREATE TABLE {schema}.federations (federation_id BYTEA PRIMARY KEY);
             CREATE TABLE {schema}.federation_observations (
                 federation_id BYTEA NOT NULL REFERENCES {schema}.federations,
                 kind TEXT NOT NULL,
                 data JSONB NOT NULL,
                 observed_at TIMESTAMPTZ NOT NULL DEFAULT now(),
                 PRIMARY KEY (federation_id, kind)
             );"
        ))
        .await?;
    setup.commit().await?;

    let test_schema = schema.clone();
    let checked = tokio::spawn(async move {
        let (mut writer, connection) = tokio_postgres::connect(&database, NoTls).await?;
        let writer_driver = tokio::spawn(connection);
        writer
            .batch_execute(&format!("SET search_path TO fmo_manifold, {test_schema}"))
            .await?;
        let result = check_moves(&mut writer).await;
        drop(writer);
        writer_driver.await??;
        result
    })
    .await;

    client
        .batch_execute(&format!(
            "DROP SCHEMA fmo_manifold CASCADE; DROP SCHEMA {schema} CASCADE"
        ))
        .await?;
    drop(client);
    driver.await??;
    checked?
}

async fn check_moves(client: &mut Client) -> anyhow::Result<()> {
    let (upgrade, installed) = MIGRATIONS.split_last().unwrap();
    for migration in installed {
        client.batch_execute(migration).await?;
    }
    let config = config(&[]);
    let federation = config.calculate_federation_id();
    let seats = FederationSeats::from_config(&config).unwrap();
    let original = signed_directory(&seats, &[]);
    let prior = verify_for_federation(&original, &seats).unwrap();
    let observed =
        |poll: i64| DateTime::<Utc>::from_timestamp(1_800_000_000 + poll * 300, 0).unwrap();
    let args = federation.consensus_encode_to_vec();
    client
        .execute("INSERT INTO federations VALUES ($1)", &[&args])
        .await?;
    client
        .execute(
            "INSERT INTO federation_observations VALUES ($1, $2, $3, $4)",
            &[
                &args,
                &SEAT_BINDINGS_OBSERVATION,
                &json!({"value": original}),
                &observed(-1),
            ],
        )
        .await?;
    client.batch_execute(upgrade).await?;

    let first_page = || Page {
        limit: Some(1),
        after: None,
    };
    assert_eq!(
        read_seat_movements(client, federation, first_page())
            .await
            .unwrap()
            .page
            .total,
        0
    );

    record_seat_bindings(
        client,
        federation,
        Some(&seats),
        Some(&original),
        observed(0),
    )
    .await?;
    let initial = read_binding_data(client, &args).await?;
    assert_eq!(initial["currently_verified"], true);
    assert!(initial["verified_pubkeys"].is_object());

    // A missing or invalid directory clears current verification and retains
    // the previous keys for movement detection.
    record_seat_bindings(client, federation, Some(&seats), None, observed(1)).await?;
    let missing = read_binding_data(client, &args).await?;
    assert_eq!(missing["currently_verified"], false);
    assert_eq!(missing["verified_pubkeys"], initial["verified_pubkeys"]);
    let reassigned = signed_directory(&seats, &[(2, 3, 1_700_000_010), (3, 4, 1_700_000_010)]);
    let next = verify_for_federation(&reassigned, &seats).unwrap();
    let mut tampered: Value = serde_json::from_str(&reassigned)?;
    tampered["seat_bindings"][2]["attestation"]["issued_at"] = json!(1_700_000_011u64);
    let invalid = crate::manifold::seat_bindings::canonical_json(&tampered).unwrap();
    record_seat_bindings(
        client,
        federation,
        Some(&seats),
        Some(&invalid),
        observed(2),
    )
    .await?;
    let unverified = read_binding_data(client, &args).await?;
    assert_eq!(unverified["currently_verified"], false);
    assert_eq!(unverified["verified_pubkeys"], initial["verified_pubkeys"]);
    assert_eq!(
        read_seat_movements(client, federation, first_page())
            .await
            .unwrap()
            .page
            .total,
        0
    );

    record_seat_bindings(
        client,
        federation,
        Some(&seats),
        Some(&reassigned),
        observed(3),
    )
    .await?;
    let recovered = read_binding_data(client, &args).await?;
    assert_eq!(recovered["currently_verified"], true);
    assert_ne!(recovered["verified_pubkeys"], initial["verified_pubkeys"]);
    record_seat_bindings(
        client,
        federation,
        Some(&seats),
        Some(&reassigned),
        observed(3),
    )
    .await?;
    let renewed = signed_directory(&seats, &[(2, 3, 1_700_000_020), (3, 4, 1_700_000_020)]);
    record_seat_bindings(
        client,
        federation,
        Some(&seats),
        Some(&renewed),
        observed(4),
    )
    .await?;
    record_seat_bindings(
        client,
        federation,
        Some(&seats),
        Some(&original),
        observed(2),
    )
    .await?;

    let current = client
        .query_one(
            "SELECT data ->> 'value', observed_at FROM federation_observations
             WHERE federation_id = $1 AND kind = $2",
            &[&args, &SEAT_BINDINGS_OBSERVATION],
        )
        .await?;
    assert_eq!(current.get::<_, String>(0), renewed);
    assert_eq!(current.get::<_, DateTime<Utc>>(1), observed(4));

    let page = read_seat_movements(client, federation, first_page())
        .await
        .unwrap();
    assert_eq!(page.page.total, 2);
    assert_eq!(page.items.len(), 1);
    let first = &page.items[0];
    let peer = usize::from(first.peer_id);
    assert!(matches!(peer, 2 | 3));
    assert_eq!(first.previous_fman_pubkey, prior[peer].fman_pubkey);
    assert_eq!(first.new_fman_pubkey, next[peer].fman_pubkey);
    assert_eq!(first.observed_at, observed(3));

    // A genuine return to the previous guardian creates a new movement.
    let reverted = signed_directory(&seats, &[(2, 1, 1_700_000_030), (3, 4, 1_700_000_020)]);
    record_seat_bindings(
        client,
        federation,
        Some(&seats),
        Some(&reverted),
        observed(5),
    )
    .await?;
    let head = read_seat_movements(client, federation, first_page())
        .await
        .unwrap();
    assert_eq!(head.page.total, 3);
    let returned = &head.items[0];
    assert_eq!(returned.peer_id, 2);
    assert_eq!(returned.previous_fman_pubkey, next[2].fman_pubkey);
    assert_eq!(returned.new_fman_pubkey, prior[2].fman_pubkey);
    assert_eq!(returned.observed_at, observed(5));

    // Adding a new move between page requests leaves the bookmarked page
    // stable.
    let tail = read_seat_movements(
        client,
        federation,
        Page {
            limit: Some(1),
            after: Some(page.page.next_after.unwrap()),
        },
    )
    .await
    .unwrap();
    assert_eq!(tail.page.total, 3);
    assert_eq!(tail.items.len(), 1);
    assert!(tail.page.next_after.is_none());
    let last = &tail.items[0];
    let other_peer = usize::from(last.peer_id);
    assert_eq!(peer + other_peer, 5);
    assert_eq!(last.previous_fman_pubkey, prior[other_peer].fman_pubkey);
    assert_eq!(last.new_fman_pubkey, next[other_peer].fman_pubkey);
    assert_eq!(last.observed_at, observed(3));

    let error = read_seat_movements(
        client,
        federation,
        Page {
            limit: Some(1),
            after: Some("!".to_owned()),
        },
    )
    .await
    .unwrap_err();
    assert_eq!(error.into_response().status(), StatusCode::BAD_REQUEST);
    Ok(())
}

async fn read_binding_data(client: &Client, federation_id: &[u8]) -> anyhow::Result<Value> {
    Ok(client
        .query_one(
            "SELECT data FROM federation_observations WHERE federation_id = $1 AND kind = $2",
            &[&federation_id, &SEAT_BINDINGS_OBSERVATION],
        )
        .await?
        .get(0))
}
