use axum::http::StatusCode;
use fedimint_core::{Amount, BitcoinHash};
use fedimint_ln_common::contracts::{ContractId, Preimage};
use fedimint_ln_common::{LightningInput, LightningInputV0};

use super::*;

fn status_of(error: anyhow::Error) -> StatusCode {
    error
        .downcast_ref::<ClientError>()
        .expect("a client error")
        .status()
}

#[test]
fn invalid_overview_params_are_bad_requests() {
    assert_eq!(
        GatewayMetricsWindow::parse(None).unwrap(),
        GatewayMetricsWindow::D7
    );
    assert_eq!(
        GatewayMetricsWindow::parse(Some("90d")).unwrap(),
        GatewayMetricsWindow::D90
    );
    assert_eq!(
        status_of(GatewayMetricsWindow::parse(Some("bogus")).unwrap_err()),
        StatusCode::BAD_REQUEST
    );

    assert_eq!(parse_overview_include(None).unwrap(), (true, true));
    assert_eq!(
        parse_overview_include(Some("trend")).unwrap(),
        (false, true)
    );
    assert_eq!(
        parse_overview_include(Some("gateways, trend")).unwrap(),
        (true, true)
    );
    assert_eq!(
        status_of(parse_overview_include(Some("gateways,foo")).unwrap_err()),
        StatusCode::BAD_REQUEST
    );
}

/// at `{V0,witness}`.
#[test]
fn settles_are_inputs_with_a_preimage_witness() {
    let input = |witness| {
        LightningInput::V0(LightningInputV0 {
            contract_id: ContractId::from_byte_array([1; 32]),
            amount: Amount::from_msats(1000),
            witness,
        })
    };
    let claim = serde_json::to_value(input(Some(Preimage([7; 32])))).unwrap();
    let refund = serde_json::to_value(input(None)).unwrap();
    assert!(!claim.pointer("/V0/witness").unwrap().is_null());
    assert!(refund.pointer("/V0/witness").unwrap().is_null());
    assert!(GATEWAY_ACTIVITY_SQL.contains("di.details #>> '{V0,witness}' IS NOT NULL"));
}

#[test]
fn gateway_status_summary_and_peer_failures() {
    assert_eq!(gateway_status(None), GatewayStatus::Unknown);
    assert_eq!(gateway_status(Some(15.0)), GatewayStatus::Online);
    assert_eq!(gateway_status(Some(15.1)), GatewayStatus::Degraded);
    assert_eq!(gateway_status(Some(30.0)), GatewayStatus::Degraded);
    assert_eq!(gateway_status(Some(31.0)), GatewayStatus::Offline);
    assert_eq!(
        gateway_status(Some(7.0 * 24.0 * 60.0)),
        GatewayStatus::Offline
    );
    assert_eq!(
        gateway_status(Some(7.0 * 24.0 * 60.0 + 1.0)),
        GatewayStatus::Retired
    );

    let gateway = |status, vetted, coverage_pct: f64, uptime_pct: f64| GatewayInfo {
        gateway_id: String::new(),
        node_pub_key: String::new(),
        lightning_alias: String::new(),
        api_endpoint: String::new(),
        vetted,
        raw: None,
        first_seen: None,
        last_seen: None,
        activity_7d: None,
        activity_window: None,
        uptime_window: None,
        metrics_window: None,
        status: Some(status),
        coverage_pct: Some(coverage_pct),
        estimated_uptime_pct: Some(uptime_pct),
        estimated_online_minutes: None,
        estimated_offline_minutes: None,
        estimated_unknown_minutes: None,
    };
    let summary = summarize(&[
        gateway(GatewayStatus::Online, true, 60.0, 80.0),
        gateway(GatewayStatus::Degraded, false, 30.0, 40.0),
        gateway(GatewayStatus::Offline, false, 0.0, 0.0),
        gateway(GatewayStatus::Unknown, false, 0.0, 0.0),
        gateway(GatewayStatus::Retired, true, 100.0, 100.0),
    ]);
    assert_eq!(
        (
            summary.total,
            summary.online,
            summary.degraded,
            summary.offline,
            summary.unknown,
            summary.retired,
            summary.vetted
        ),
        (4, 1, 1, 1, 1, 1, 1)
    );
    // Coverage over every active gateway, uptime over the polled ones
    assert_eq!(summary.avg_coverage_pct, Some(22.5));
    assert_eq!(summary.avg_uptime_pct, Some(60.0));

    let empty = summarize(&[gateway(GatewayStatus::Retired, false, 50.0, 50.0)]);
    assert_eq!((empty.total, empty.retired), (0, 1));
    assert_eq!(empty.avg_coverage_pct, None);
    assert_eq!(empty.avg_uptime_pct, None);

    let announcements = Announcements {
        merged: HashMap::new(),
        answered: 0,
        failed: vec![
            (fedimint_core::PeerId::from(0), PeerFailure::TimedOut),
            (
                fedimint_core::PeerId::from(2),
                PeerFailure::Failed("connection refused".to_owned()),
            ),
        ],
    };
    assert!(!announcements.all_timed_out());
    assert_eq!(
        announcements.describe_failures(),
        "peer 0: no answer within 10s; peer 2: connection refused"
    );
}

fn uptime(online_minutes: u64, offline_minutes: u64) -> GatewayUptimeMetrics {
    GatewayUptimeMetrics {
        sample_count: (online_minutes + offline_minutes) / 5,
        seen_samples: online_minutes / 5,
        online_minutes,
        offline_minutes,
        uptime_pct: 0.0,
        buckets: Vec::new(),
    }
}

#[test]
fn window_estimates_match_the_gateways_page() {
    let estimate = WindowEstimate::new(
        Some(&uptime(540, 180)),
        GatewayStatus::Online,
        Some(1.0),
        1440.0,
    );
    assert_eq!(
        estimate,
        WindowEstimate {
            coverage_pct: 50.0,
            uptime_pct: 75.0,
            online_minutes: 540.0,
            offline_minutes: 180.0,
            unknown_minutes: 720.0,
        }
    );

    let estimate = WindowEstimate::new(
        Some(&uptime(1500, 300)),
        GatewayStatus::Online,
        Some(1.0),
        1440.0,
    );
    assert_eq!(estimate.online_minutes, 1200.0);
    assert_eq!(estimate.offline_minutes, 240.0);
    assert_eq!(estimate.unknown_minutes, 0.0);
    assert_eq!(estimate.coverage_pct, 100.0);

    let estimate = WindowEstimate::new(
        Some(&uptime(600, 0)),
        GatewayStatus::Offline,
        Some(100.0),
        1440.0,
    );
    assert_eq!(estimate.offline_minutes, 100.0);
    assert_eq!(estimate.unknown_minutes, 740.0);
    assert_eq!(estimate.uptime_pct, 100.0);
    let estimate = WindowEstimate::new(
        Some(&uptime(600, 0)),
        GatewayStatus::Offline,
        Some(5000.0),
        1440.0,
    );
    assert_eq!(estimate.offline_minutes, 840.0);
    assert_eq!(estimate.unknown_minutes, 0.0);

    let estimate = WindowEstimate::new(None, GatewayStatus::Unknown, None, 1440.0);
    assert_eq!(
        estimate,
        WindowEstimate {
            coverage_pct: 0.0,
            uptime_pct: 0.0,
            online_minutes: 0.0,
            offline_minutes: 0.0,
            unknown_minutes: 1440.0,
        }
    );
}

#[tokio::test]
#[ignore = "requires an empty isolated FMO_TEST_DATABASE"]
async fn postgres_gateway_activity_follows_each_contract() -> anyhow::Result<()> {
    let database = std::env::var("FMO_TEST_DATABASE")
        .expect("Set FMO_TEST_DATABASE to an empty isolated database");
    let pool = deadpool_postgres::Config {
        url: Some(database),
        ..Default::default()
    }
    .create_pool(
        Some(deadpool_postgres::Runtime::Tokio1),
        tokio_postgres::NoTls,
    )?;
    let mut connection = pool.get().await?;
    let tx = connection.transaction().await?;
    tx.batch_execute(
        r#"CREATE TABLE transactions(federation_id BYTEA, txid BYTEA, session_index INTEGER);
         CREATE TABLE session_times(federation_id BYTEA, session_index INTEGER,
             estimated_session_timestamp TIMESTAMP);
         CREATE TABLE transaction_inputs(federation_id BYTEA, txid BYTEA, in_index INTEGER, kind TEXT,
             ln_contract_id BYTEA);
         CREATE TABLE transaction_input_details(federation_id BYTEA, txid BYTEA, in_index INTEGER, details JSONB);
         CREATE TABLE transaction_outputs(federation_id BYTEA, txid BYTEA, out_index INTEGER, kind TEXT,
             ln_contract_interaction_kind TEXT, ln_contract_id BYTEA, amount_msat BIGINT);
         CREATE TABLE transaction_output_details(federation_id BYTEA, txid BYTEA, out_index INTEGER, details JSONB);
         INSERT INTO session_times VALUES
             ('\x01', 0, '2026-11-01'), ('\x01', 1, '2026-12-02'), ('\x01', 2, NULL), ('\x02', 1, '2026-12-02');
         INSERT INTO transactions VALUES
             ('\x01', '\xa0', 0), ('\x01', '\xa1', 1), ('\x01', '\xa2', 1), ('\x01', '\xa3', 2), ('\x02', '\xb1', 1);
         INSERT INTO transaction_outputs VALUES
             ('\x01', '\xa0', 0, 'ln', 'fund', '\xc0', 5000),
             ('\x01', '\xa1', 0, 'ln', 'fund', '\xc1', 1000),
             ('\x01', '\xa1', 1, 'ln', 'fund', '\xc2', 200),
             ('\x01', '\xa1', 2, 'ln', 'fund', '\xc3', 30),
             ('\x01', '\xa1', 3, 'ln', 'fund', '\xc4', NULL),
             ('\x01', '\xa1', 4, 'ln', 'offer', '\xc3', NULL),
             ('\x01', '\xa1', 5, 'mint', NULL, NULL, 77),
             ('\x01', '\xa1', 6, 'ln', 'fund', '\xc5', 900),
             ('\x01', '\xa2', 0, 'ln', 'cancel', '\xc2', NULL),
             ('\x01', '\xa2', 1, 'ln', 'cancel', '\xc0', NULL),
             ('\x01', '\xa2', 2, 'ln', 'fund', '\xc1', 1),
             ('\x01', '\xa3', 0, 'ln', 'fund', '\xc6', 8000),
             ('\x02', '\xb1', 0, 'ln', 'fund', '\xc1', 4000);
         INSERT INTO transaction_output_details
             SELECT federation_id, txid, out_index, CASE ln_contract_id
                 WHEN '\xc3' THEN '{"V0":{"Contract":{"contract":{"Incoming":{"gateway_key":"g1"}}}}}'::jsonb
                 WHEN '\xc4' THEN '{"V0":{"Contract":{"contract":{"Outgoing":{"gateway_key":"g2"}}}}}'::jsonb
                 WHEN '\xc5' THEN '{"V0":{}}'::jsonb
                 ELSE '{"V0":{"Contract":{"contract":{"Outgoing":{"gateway_key":"g1"}}}}}'::jsonb END
             FROM transaction_outputs WHERE ln_contract_interaction_kind = 'fund';
         INSERT INTO transaction_inputs VALUES
             ('\x01', '\xa2', 0, 'ln', '\xc1'), ('\x01', '\xa2', 1, 'ln', '\xc2'),
             ('\x01', '\xa2', 2, 'ln', '\xc3'), ('\x01', '\xa2', 3, 'ln', '\xc0'),
             ('\x01', '\xa2', 4, 'ln', '\xc4'), ('\x01', '\xa2', 5, 'mint', NULL);
         INSERT INTO transaction_input_details VALUES
             ('\x01', '\xa2', 0, '{"V0":{"witness":"07"}}'), ('\x01', '\xa2', 1, '{"V0":{"witness":null}}'),
             ('\x01', '\xa2', 2, '{"V0":{"witness":null}}'), ('\x01', '\xa2', 3, '{"V0":{"witness":"07"}}');"#,
    )
    .await?;
    let window_start = chrono::NaiveDate::from_ymd_opt(2026, 12, 1)
        .and_then(|day| day.and_hms_opt(0, 0, 0))
        .expect("valid time");
    let mut activity: Vec<(String, i64, i64, i64, i64)> = tx
        .query(GATEWAY_ACTIVITY_SQL, &[&vec![1u8], &window_start])
        .await?
        .iter()
        .map(|row| (row.get(0), row.get(1), row.get(2), row.get(3), row.get(4)))
        .collect();
    activity.sort();
    assert_eq!(
        activity,
        [("g1".into(), 4, 2, 1, 1231), ("g2".into(), 1, 0, 0, 0)]
    );
    Ok(())
}
