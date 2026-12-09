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

#[test]
fn rolls_balances_back_by_later_flows_until_expiry() -> anyhow::Result<()> {
    let alpha = CustodySource {
        balance: Some(Amount::from_msats(1_000)),
        flows: BTreeMap::from([(day(3), flow(300)), (day(5), flow(100))]),
        active_days: (1..=5).map(day).collect(),
        ..Default::default()
    };
    let bravo = CustodySource {
        balance: Some(Amount::from_msats(500)),
        expiry: Some(unix(day(4), 12)),
        flows: BTreeMap::from([(day(2), flow(-200))]),
        active_days: (1..=5).map(day).collect(),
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
        ..Default::default()
    };
    let unreported = CustodySource {
        active_days: [day(1), day(2)].into(),
        ..Default::default()
    };
    let inconsistent = CustodySource {
        balance: Some(Amount::from_msats(50)),
        flows: BTreeMap::from([(day(2), flow(80))]),
        active_days: [day(1), day(2)].into(),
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
        active_days: (1..=3).map(day).collect(),
        ..Default::default()
    };
    let settled = CustodySource {
        balance: Some(Amount::from_msats(50)),
        active_days: (1..=3).map(day).collect(),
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
fn inconsistent_rollbacks_keep_a_bounded_sample() -> anyhow::Result<()> {
    let sources = (0..MAX_INCONSISTENT_EXAMPLES + 3)
        .map(|_| CustodySource {
            balance: Some(Amount::from_msats(10)),
            flows: BTreeMap::from([(day(2), flow(20))]),
            active_days: [day(1)].into(),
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
    let pool = crate::runtime::pool(&std::env::var("FMO_WORK_TEST_DATABASE")?, 1, false)?;
    let mut connection = pool.get().await?;
    let tx = connection.transaction().await?;
    tx.batch_execute(
        "SET LOCAL TIME ZONE 'Europe/Berlin';
         CREATE TEMP TABLE federations(federation_id BYTEA PRIMARY KEY);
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
    let alpha = vec![0xaa_u8; 32];
    let bravo = vec![0xbb_u8; 32];
    tx.execute(
        "INSERT INTO federations VALUES ($1), ($2)",
        &[&alpha, &bravo],
    )
    .await?;
    tx.execute(
        "INSERT INTO session_times VALUES
             ($1, 0, '2026-11-30 10:00'), ($1, 1, '2026-12-01 23:30'), ($1, 2, '2026-12-03 00:10')",
        &[&alpha],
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
    let alpha_id = federation_id_from_db(&alpha)?;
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
    assert_eq!(
        unresolved_ledgers(&tx, &kinds).await?,
        HashSet::from([alpha_id])
    );
    let sessions = session_days(&tx, day(0), day(2)).await?;
    assert_eq!(
        sessions,
        HashMap::from([(alpha_id, BTreeSet::from([day(0), day(2)]))])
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
async fn postgres_an_unresolved_deposit_before_the_window_leaves_the_ledger_unknown(
) -> anyhow::Result<()> {
    let pool = crate::runtime::pool(&std::env::var("FMO_WORK_TEST_DATABASE")?, 1, false)?;
    let mut connection = pool.get().await?;
    let tx = connection.transaction().await?;
    tx.batch_execute(
        "CREATE TEMP TABLE federations(federation_id BYTEA PRIMARY KEY);
         CREATE TEMP TABLE transaction_inputs(federation_id BYTEA, txid BYTEA, kind TEXT, amount_msat BIGINT);
         CREATE TEMP TABLE transaction_outputs(federation_id BYTEA, txid BYTEA, kind TEXT, amount_msat BIGINT);",
    )
    .await?;
    let (pending, settled, other_kind) = (vec![0xaa_u8; 32], vec![0xbb_u8; 32], vec![0xcc_u8; 32]);
    tx.execute(
        "INSERT INTO federations VALUES ($1), ($2), ($3)",
        &[&pending, &settled, &other_kind],
    )
    .await?;
    tx.execute(
        "INSERT INTO transaction_inputs VALUES
             ($1, '\\x01', 'wallet', NULL), ($2, '\\x02', 'wallet', 700), ($3, '\\x03', 'mint', NULL)",
        &[&pending, &settled, &other_kind],
    )
    .await?;
    tx.execute(
        "INSERT INTO transaction_outputs VALUES ($1, '\\x02', 'wallet', 200)",
        &[&settled],
    )
    .await?;

    let kinds = ["wallet".to_owned()];
    assert_eq!(
        unresolved_ledgers(&tx, &kinds).await?,
        HashSet::from([federation_id_from_db(&pending)?])
    );
    tx.execute(
        "INSERT INTO transaction_outputs VALUES ($1, '\\x04', 'wallet', NULL)",
        &[&settled],
    )
    .await?;
    assert_eq!(
        unresolved_ledgers(&tx, &kinds).await?,
        HashSet::from([
            federation_id_from_db(&pending)?,
            federation_id_from_db(&settled)?
        ])
    );
    Ok(())
}
