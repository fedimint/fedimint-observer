use chrono::{Days, NaiveDate, NaiveTime};

use super::*;

fn day(n: u64) -> NaiveDate {
    NaiveDate::from_ymd_opt(2026, 12, 1).expect("valid date") + Days::new(n)
}

fn assets(held: u64, reporting: u64, unknown: u64) -> ActiveAssets {
    ActiveAssets {
        held: Amount::from_msats(held),
        reporting,
        unknown,
    }
}

fn flow(delta: i64) -> DailyFlow {
    DailyFlow {
        delta,
        unresolved: false,
    }
}

fn unix(day: NaiveDate, hour: u32) -> u64 {
    let time = NaiveTime::from_hms_opt(hour, 0, 0).expect("valid time");
    u64::try_from(day.and_time(time).and_utc().timestamp()).expect("after 1970")
}

fn all_days(from: u64, to: u64) -> BTreeSet<NaiveDate> {
    (from..=to).map(day).collect()
}

#[test]
fn rolls_balances_back_by_later_flows_until_expiry() -> anyhow::Result<()> {
    let alpha = CustodySource {
        balance: Some(Amount::from_msats(1_000)),
        flows: BTreeMap::from([(day(3), flow(300)), (day(5), flow(100))]),
        active_days: all_days(1, 5),
        covered_days: all_days(1, 5),
        ..Default::default()
    };
    let bravo = CustodySource {
        balance: Some(Amount::from_msats(500)),
        expiry: Some(unix(day(4), 12)),
        flows: BTreeMap::from([(day(2), flow(-200))]),
        active_days: all_days(1, 5),
        covered_days: all_days(1, 5),
        ..Default::default()
    };

    assert_eq!(
        estimate(&[alpha, bravo], day(1)..=day(4))?.days,
        [
            (day(1), assets(1_300, 2, 0)),
            (day(2), assets(1_100, 2, 0)),
            (day(3), assets(1_400, 2, 0)),
            (day(4), assets(900, 1, 0)),
        ]
    );
    Ok(())
}

#[test]
fn days_without_a_session_or_a_known_balance_are_not_measured() -> anyhow::Result<()> {
    let late = CustodySource {
        balance: Some(Amount::from_msats(100)),
        active_days: [day(2)].into(),
        covered_days: [day(2)].into(),
        ..Default::default()
    };
    let unreported = CustodySource {
        active_days: all_days(1, 2),
        covered_days: all_days(1, 2),
        ..Default::default()
    };
    let inconsistent = CustodySource {
        balance: Some(Amount::from_msats(50)),
        flows: BTreeMap::from([(day(2), flow(80))]),
        active_days: all_days(1, 2),
        covered_days: all_days(1, 2),
        ..Default::default()
    };

    let estimates = estimate(&[late, unreported, inconsistent], day(1)..=day(2))?;
    assert_eq!(estimates.days, [(day(2), assets(150, 2, 1))]);
    assert_eq!(estimates.inconsistent, 1);
    assert_eq!(
        estimates.examples,
        [Inconsistent {
            source: 2,
            day: day(1),
            msats: -30,
        }]
    );
    Ok(())
}

#[test]
fn an_unresolved_amount_leaves_every_day_unknown() -> anyhow::Result<()> {
    let pending_deposit = CustodySource {
        balance: Some(Amount::from_msats(1_000)),
        flows: BTreeMap::from([
            (
                day(2),
                DailyFlow {
                    delta: 0,
                    unresolved: true,
                },
            ),
            (day(3), flow(100)),
        ]),
        active_days: all_days(1, 3),
        covered_days: all_days(1, 3),
        ..Default::default()
    };
    let settled = CustodySource {
        balance: Some(Amount::from_msats(50)),
        active_days: all_days(1, 3),
        covered_days: all_days(1, 3),
        ..Default::default()
    };

    assert_eq!(
        estimate(&[pending_deposit, settled], day(1)..=day(3))?.days,
        [
            (day(1), assets(50, 1, 1)),
            (day(2), assets(50, 1, 1)),
            (day(3), assets(50, 1, 1)),
        ]
    );
    Ok(())
}

#[test]
fn uncovered_active_days_count_as_unknown() -> anyhow::Result<()> {
    let lagging = CustodySource {
        balance: Some(Amount::from_msats(500)),
        flows: BTreeMap::from([(day(2), flow(100))]),
        active_days: all_days(1, 2),
        covered_days: [day(1)].into(),
        ..Default::default()
    };
    let caught_up = CustodySource {
        balance: Some(Amount::from_msats(200)),
        active_days: all_days(1, 2),
        covered_days: all_days(1, 2),
        ..Default::default()
    };

    assert_eq!(
        estimate(&[lagging, caught_up], day(1)..=day(2))?.days,
        [(day(1), assets(600, 2, 0)), (day(2), assets(200, 1, 1)),]
    );
    Ok(())
}

#[test]
fn polled_balances_add_to_the_ledger_on_the_days_they_are_known() -> anyhow::Result<()> {
    let both = CustodySource {
        balance: Some(Amount::from_msats(500)),
        flows: BTreeMap::from([(day(2), flow(100))]),
        active_days: all_days(1, 3),
        covered_days: all_days(1, 3),
        polled: Some(BTreeMap::from([
            (day(1), Amount::from_msats(70)),
            (day(3), Amount::from_msats(90)),
        ])),
        ..Default::default()
    };
    let without_history = CustodySource {
        balance: Some(Amount::ZERO),
        active_days: all_days(1, 3),
        covered_days: all_days(1, 3),
        polled: Some(BTreeMap::new()),
        ..Default::default()
    };

    assert_eq!(
        estimate(&[both, without_history], day(1)..=day(3))?.days,
        [(day(1), assets(470, 1, 1)), (day(3), assets(590, 1, 1))]
    );
    Ok(())
}

#[test]
fn guardian_session_reference_ignores_faulty_outliers_and_requires_quorum() {
    assert_eq!(guardian_session_reference(1, &[]), None);
    assert_eq!(guardian_session_reference(1, &[10]), Some(10));
    assert_eq!(guardian_session_reference(4, &[10, 10]), None);
    assert_eq!(
        guardian_session_reference(4, &[999_999, 10, 10, 10]),
        Some(10)
    );
    assert_eq!(guardian_session_reference(4, &[10, 10, 10, 1]), Some(10));
    assert_eq!(guardian_session_reference(4, &[10, 10, 9]), Some(10));
    assert_eq!(guardian_session_reference(4, &[10, 9, 9]), Some(9));
}

#[test]
fn inconsistent_rollbacks_keep_a_bounded_sample() -> anyhow::Result<()> {
    let sources = (0..MAX_INCONSISTENT_EXAMPLES + 3)
        .map(|_| CustodySource {
            balance: Some(Amount::from_msats(10)),
            flows: BTreeMap::from([(day(2), flow(20))]),
            active_days: [day(1)].into(),
            covered_days: [day(1)].into(),
            ..Default::default()
        })
        .collect::<Vec<_>>();

    let estimates = estimate(&sources, day(1)..=day(1))?;
    assert!(estimates.days.is_empty());
    assert_eq!(estimates.inconsistent, MAX_INCONSISTENT_EXAMPLES + 3);
    assert_eq!(estimates.examples.len(), MAX_INCONSISTENT_EXAMPLES);
    Ok(())
}

#[tokio::test]
#[ignore = "requires an isolated FMO_WORK_TEST_DATABASE"]
async fn postgres_custody_estimates_date_wallet_flows_and_keep_recorded_days() -> anyhow::Result<()>
{
    use fedimint_core::config::{ClientConfig, GlobalClientConfig, PeerUrl};
    use fedimint_core::encoding::Encodable;
    use fedimint_core::module::CoreConsensusVersion;
    use fedimint_core::util::SafeUrl;
    use fedimint_core::PeerId;

    let pool = crate::runtime::pool(&std::env::var("FMO_WORK_TEST_DATABASE")?, 1, false)?;
    let mut connection = pool.get().await?;
    let tx = connection.transaction().await?;
    tx.batch_execute(
        "SET LOCAL TIME ZONE 'Europe/Berlin';
         CREATE TEMP TABLE federations(federation_id BYTEA PRIMARY KEY, config BYTEA NOT NULL);
         CREATE TEMP TABLE sessions(federation_id BYTEA NOT NULL, session_index INTEGER NOT NULL);
         CREATE TEMP TABLE federation_session_counts(federation_id BYTEA PRIMARY KEY, session_count BIGINT NOT NULL);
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
    let test_config = |url: &str| ClientConfig {
        global: GlobalClientConfig {
            api_endpoints: BTreeMap::from([(
                PeerId::from(0),
                PeerUrl {
                    url: SafeUrl::parse(url).expect("valid test URL"),
                    name: "g0".to_owned(),
                },
            )]),
            broadcast_public_keys: None,
            consensus_version: CoreConsensusVersion::new(0, 0),
            meta: BTreeMap::new(),
        },
        modules: BTreeMap::new(),
    };
    let alpha_cfg = test_config("wss://alpha.example.com");
    let bravo_cfg = test_config("wss://bravo.example.com");
    let alpha_id = alpha_cfg.global.calculate_federation_id();
    let bravo_id = bravo_cfg.global.calculate_federation_id();
    let alpha = alpha_id.consensus_encode_to_vec();
    let bravo = bravo_id.consensus_encode_to_vec();
    tx.execute(
        "INSERT INTO federations VALUES ($1, $2), ($3, $4)",
        &[
            &alpha,
            &alpha_cfg.consensus_encode_to_vec(),
            &bravo,
            &bravo_cfg.consensus_encode_to_vec(),
        ],
    )
    .await?;
    tx.execute(
        "INSERT INTO sessions VALUES ($1, 0), ($1, 1), ($1, 2), ($2, 0), ($2, 1)",
        &[&alpha, &bravo],
    )
    .await?;
    tx.execute(
        "INSERT INTO federation_session_counts VALUES ($1, 3), ($2, 2)",
        &[&alpha, &bravo],
    )
    .await?;
    tx.execute(
        "INSERT INTO guardian_health VALUES
             ($1, '2026-12-04 12:00', 0, '{\"federation\": {\"session_count\": 3}}'),
             ($2, '2026-12-04 12:00', 0, '{\"federation\": {\"session_count\": 10}}')",
        &[&alpha, &bravo],
    )
    .await?;
    tx.execute(
        "INSERT INTO session_times VALUES
             ($1, 0, '2026-11-30 10:00'), ($1, 1, '2026-12-01 23:30'), ($1, 2, '2026-12-03 00:10'),
             ($2, 0, '2026-12-01 12:00'), ($2, 1, '2026-12-03 12:00')",
        &[&alpha, &bravo],
    )
    .await?;
    tx.execute(
        "INSERT INTO transactions VALUES ($1, '\\x01', 0), ($1, '\\x02', 1), ($1, '\\x03', 2)",
        &[&alpha],
    )
    .await?;
    tx.execute(
        "INSERT INTO transaction_inputs VALUES
             ($1, '\\x01', 'wallet', 1000), ($1, '\\x02', 'wallet', 500), ($1, '\\x02', 'mint', 999)",
        &[&alpha],
    )
    .await?;
    tx.execute(
        "INSERT INTO transaction_outputs VALUES
             ($1, '\\x02', 'walletv2', 200), ($1, '\\x03', 'wallet', 300), ($1, '\\x03', 'wallet', NULL)",
        &[&alpha],
    )
    .await?;
    let kinds = ["wallet".to_owned(), "walletv2".to_owned()];

    let flows = daily_flows(&tx, day(0), &kinds).await?;
    assert_eq!(
        flows,
        HashMap::from([(
            alpha_id,
            BTreeMap::from([
                (day(0), flow(300)),
                (
                    day(2),
                    DailyFlow {
                        delta: -300,
                        unresolved: true
                    }
                ),
            ])
        )])
    );
    let federations = vec![
        Federation {
            federation_id: alpha_id,
            config: alpha_cfg,
        },
        Federation {
            federation_id: bravo_id,
            config: bravo_cfg,
        },
    ];
    let coverage = session_coverage(&tx, &federations, day(0), day(2)).await?;
    assert_eq!(
        coverage,
        HashMap::from([
            (
                alpha_id,
                DayCoverage {
                    active: BTreeSet::from([day(0), day(2)]),
                    covered: BTreeSet::from([day(0), day(2)]),
                }
            ),
            (
                bravo_id,
                DayCoverage {
                    active: BTreeSet::from([day(0), day(2)]),
                    covered: BTreeSet::from([day(0)]),
                }
            ),
        ])
    );

    tx.execute(
        "INSERT INTO observer_daily_custody VALUES
             ($1, now(), 5, 1, 0, NULL, true),
             ($2, now(), 7, 1, 0, 9, false),
             ($3, now(), 8, 1, 0, NULL, true)",
        &[&day(0), &day(1), &day(2)],
    )
    .await?;
    store(
        &tx,
        day(0)..=day(2),
        &[(day(1), assets(9, 1, 0)), (day(2), assets(11, 2, 1))],
    )
    .await?;
    let stored = tx
        .query(
            "SELECT day, assets_msat, reporting, unknown, observed_federations, estimated
             FROM observer_daily_custody ORDER BY day",
            &[],
        )
        .await?
        .iter()
        .map(|row| {
            (
                row.get::<_, NaiveDate>(0),
                row.get::<_, i64>(1),
                row.get::<_, i64>(2),
                row.get::<_, i64>(3),
                row.get::<_, Option<i64>>(4),
                row.get::<_, bool>(5),
            )
        })
        .collect::<Vec<_>>();
    assert_eq!(
        stored,
        [
            (day(1), 7, 1, 0, Some(9), false),
            (day(2), 11, 2, 1, None, true),
        ]
    );
    Ok(())
}

#[tokio::test]
#[ignore = "requires an isolated FMO_WORK_TEST_DATABASE"]
async fn postgres_custody_coverage_uses_reports_from_rounds_after_the_cutoff() -> anyhow::Result<()>
{
    use fedimint_core::config::{ClientConfig, GlobalClientConfig, PeerUrl};
    use fedimint_core::encoding::Encodable;
    use fedimint_core::module::CoreConsensusVersion;
    use fedimint_core::util::SafeUrl;
    use fedimint_core::PeerId;

    let pool = crate::runtime::pool(&std::env::var("FMO_WORK_TEST_DATABASE")?, 1, false)?;
    let mut connection = pool.get().await?;
    let tx = connection.transaction().await?;
    tx.batch_execute(
        "CREATE TEMP TABLE federations(federation_id BYTEA PRIMARY KEY, config BYTEA NOT NULL);
         CREATE TEMP TABLE sessions(federation_id BYTEA NOT NULL, session_index INTEGER NOT NULL);
         CREATE TEMP TABLE federation_session_counts(federation_id BYTEA PRIMARY KEY, session_count BIGINT NOT NULL);
         CREATE TEMP TABLE guardian_health(
             federation_id BYTEA NOT NULL, time TIMESTAMP NOT NULL, guardian_id INTEGER NOT NULL, status JSONB);
         CREATE TEMP TABLE guardian_health_hourly(
             federation_id BYTEA NOT NULL, guardian_id INTEGER NOT NULL, hour TIMESTAMP NOT NULL,
             online_samples INTEGER NOT NULL);
         CREATE TEMP TABLE session_times(
             federation_id BYTEA, session_index INTEGER, estimated_session_timestamp TIMESTAMP);",
    )
    .await?;
    let test_config = |url: &str| ClientConfig {
        global: GlobalClientConfig {
            api_endpoints: BTreeMap::from([(
                PeerId::from(0),
                PeerUrl {
                    url: SafeUrl::parse(url).expect("valid test URL"),
                    name: "g0".to_owned(),
                },
            )]),
            broadcast_public_keys: None,
            consensus_version: CoreConsensusVersion::new(0, 0),
            meta: BTreeMap::new(),
        },
        modules: BTreeMap::new(),
    };
    let configs = [
        test_config("wss://later.example.com"),
        test_config("wss://straddling.example.com"),
        test_config("wss://behind.example.com"),
    ];
    let federations = configs
        .iter()
        .map(|config| Federation {
            federation_id: config.global.calculate_federation_id(),
            config: config.clone(),
        })
        .collect::<Vec<_>>();
    let [later, straddling, behind] =
        [0, 1, 2].map(|index| federations[index].federation_id.consensus_encode_to_vec());
    for (key, config) in [&later, &straddling, &behind].into_iter().zip(&configs) {
        tx.execute(
            "INSERT INTO federations VALUES ($1, $2)",
            &[key, &config.consensus_encode_to_vec()],
        )
        .await?;
    }
    tx.execute(
        "INSERT INTO sessions VALUES ($1, 0), ($1, 1), ($2, 0), ($2, 1), ($3, 0)",
        &[&later, &straddling, &behind],
    )
    .await?;
    tx.execute(
        "INSERT INTO federation_session_counts VALUES ($1, 2), ($2, 2), ($3, 1)",
        &[&later, &straddling, &behind],
    )
    .await?;
    tx.execute(
        "INSERT INTO session_times VALUES
             ($1, 0, '2026-12-02 08:00'), ($1, 1, '2026-12-03 10:00'),
             ($2, 0, '2026-12-02 08:00'), ($2, 1, '2026-12-03 10:00'),
             ($3, 0, '2026-12-03 10:00')",
        &[&later, &straddling, &behind],
    )
    .await?;
    tx.execute(
        "INSERT INTO guardian_health VALUES
             ($1, '2026-12-05 09:00', 0, '{\"federation\": {\"session_count\": 2}}'),
             ($1, '2026-12-06 09:00', 0, NULL),
             ($2, '2026-12-04 00:01', 0, '{\"federation\": {\"session_count\": 2}}'),
             ($3, '2026-12-04 06:00', 0, '{\"federation\": {\"session_count\": 3}}')",
        &[&later, &straddling, &behind],
    )
    .await?;
    tx.execute(
        "INSERT INTO guardian_health_hourly
         SELECT federation_id, guardian_id, date_trunc('hour', time), (status IS NOT NULL)::int
         FROM guardian_health",
        &[],
    )
    .await?;

    let covered = |coverage: &HashMap<FederationId, DayCoverage>, index: usize| {
        coverage[&federations[index].federation_id]
            .covered
            .contains(&day(2))
    };
    for to in [day(2), day(5)] {
        let coverage = session_coverage(&tx, &federations, day(0), to).await?;
        assert!(
            covered(&coverage, 0),
            "a report two days later still covers the day"
        );
        assert!(
            !covered(&coverage, 1),
            "a round that started before midnight proves nothing"
        );
        assert!(
            !covered(&coverage, 2),
            "guardians reported more sessions than were stored"
        );
    }

    let recent = guardian_sessions(&tx, &federations, Some(24 * 60)).await?;
    assert!(recent.is_empty());
    let last = guardian_sessions(&tx, &federations, None).await?;
    assert_eq!(
        last,
        HashMap::from([
            (federations[0].federation_id, 2),
            (federations[1].federation_id, 2),
            (federations[2].federation_id, 3),
        ])
    );
    Ok(())
}
