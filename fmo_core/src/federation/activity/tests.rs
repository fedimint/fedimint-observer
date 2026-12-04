use std::collections::BTreeMap;

use fedimint_core::config::{GlobalClientConfig, PeerUrl};
use fedimint_core::module::CoreConsensusVersion;
use fedimint_core::PeerId;

use super::*;

#[test]
fn bounds_dates_guardian_counts_and_selection() {
    let today = NaiveDate::from_ymd_opt(2026, 12, 4).unwrap();
    let (from, to) = SeriesQuery::default().range(today).unwrap();
    assert_eq!(to, today);
    assert_eq!((to - from).num_days(), 89);
    assert!(SeriesQuery {
        from: Some(today - Days::new(366)),
        ..Default::default()
    }
    .range(today)
    .is_err());

    let id = "ab".repeat(32);
    let selected = SeriesQuery {
        ids: Some(format!("{id},{}", id.to_uppercase())),
        scope: Scope::Selected,
        ..Default::default()
    };
    assert_eq!(selected.selected_ids().unwrap(), Some(vec![vec![0xab; 32]]));
    assert!(SeriesQuery {
        scope: Scope::All,
        ..selected
    }
    .selected_ids()
    .is_err());
    assert!(SeriesQuery {
        min_guardians: Some(4),
        max_guardians: Some(2),
        ..Default::default()
    }
    .check_guardian_range()
    .is_err());
}

#[test]
fn reads_activity_query_parameters_from_http() {
    let uri = "/federations/activity/sources?search=Alpha&limit=12&after=cursor"
        .parse()
        .unwrap();
    let Query(params) = Query::<SourcesQuery>::try_from_uri(&uri).unwrap();
    assert_eq!(params.search.as_deref(), Some("Alpha"));
    assert_eq!(params.limit, Some(12));
    assert_eq!(params.after.as_deref(), Some("cursor"));

    let uri = "/federations/activity?from=2026-11-01&to=2026-11-30&scope=selected&interval=weekday&min_guardians=4"
        .parse()
        .unwrap();
    let Query(params) = Query::<SeriesQuery>::try_from_uri(&uri).unwrap();
    assert_eq!(params.interval, ActivityInterval::Weekday);
    assert_eq!(params.selected_ids().unwrap(), Some(Vec::new()));
    assert_eq!(params.min_guardians, Some(4));
}

fn test_config(name: &str, guardians: u16) -> anyhow::Result<ClientConfig> {
    let api_endpoints = (0..guardians)
        .map(|peer| {
            Ok((
                PeerId::from(peer),
                PeerUrl {
                    url: format!("wss://guardian-{peer}.example.invalid/").parse()?,
                    name: format!("Guardian {peer}"),
                },
            ))
        })
        .collect::<anyhow::Result<_>>()?;
    Ok(ClientConfig {
        global: GlobalClientConfig {
            api_endpoints,
            broadcast_public_keys: None,
            consensus_version: CoreConsensusVersion::new(0, 0),
            meta: BTreeMap::from([("federation_name".to_owned(), name.to_owned())]),
        },
        modules: BTreeMap::new(),
    })
}

#[tokio::test]
#[ignore = "requires an isolated FMO_WORK_TEST_DATABASE"]
async fn postgres_activity_api_filters_groups_and_pages_rollups() -> anyhow::Result<()> {
    let pool = crate::runtime::pool(&std::env::var("FMO_WORK_TEST_DATABASE")?, 1, false)?;
    let mut connection = pool.get().await?;
    let tx = connection.transaction().await?;
    tx.batch_execute(
        "CREATE TEMP TABLE federations(federation_id BYTEA PRIMARY KEY, config BYTEA);
         CREATE TEMP TABLE federation_observations(federation_id BYTEA, kind TEXT, data JSONB);
         CREATE TEMP TABLE session_time_repairs(federation_id BYTEA, block_height INTEGER, attempted_at TIMESTAMPTZ);
         CREATE TEMP TABLE federation_module_activity(
             federation_id BYTEA, day DATE, module TEXT, federation_count BIGINT, federation_volume_msat BIGINT,
             user_count BIGINT, user_volume_msat BIGINT);",
    )
    .await?;
    let alpha = vec![0xaa_u8; 32];
    let bravo = vec![0xbb_u8; 32];
    for (id, name, guardians) in [(&alpha, "Alpha Mint", 4), (&bravo, "Bravo Mint", 2)] {
        let config = test_config(name, guardians)?.consensus_encode_to_vec();
        tx.execute("INSERT INTO federations VALUES ($1, $2)", &[id, &config])
            .await?;
    }
    tx.execute(
        "INSERT INTO federation_observations
         VALUES ($1, 'manifold-seat-bindings', '{\"verified_pubkeys\":{\"0\":\"key\"}}'),
                ($2, 'meta', '{\"federation_name\":\"Bravo Community\"}')",
        &[&alpha, &bravo],
    )
    .await?;
    tx.execute(
        "INSERT INTO federation_module_activity VALUES
             ($1, '2026-12-01', 'ln', 3, 1200, 1, 700),
             ($1, '2026-12-02', 'ln', 1, 150, 0, 0),
             ($2, '2026-12-01', 'mint', 2, 900, 2, 900)",
        &[&alpha, &bravo],
    )
    .await?;
    tx.execute(
        "INSERT INTO session_time_repairs VALUES ($1, -1, NULL)",
        &[&bravo],
    )
    .await?;

    let from = NaiveDate::from_ymd_opt(2026, 12, 1).unwrap();
    let to = from + Days::new(3);
    let week = SeriesQuery {
        interval: ActivityInterval::Week,
        ..Default::default()
    };
    let result = load_series(&tx, &week, from, to, None).await?;
    assert_eq!((result.federations, result.pending_federations), (2, 1));
    assert_eq!(result.buckets.len(), 1);
    let bucket = &result.buckets[0];
    assert_eq!(bucket.bucket, "2026-11-30");
    assert_eq!(bucket.module, "ln");
    assert_eq!(
        (
            bucket.federation_count,
            bucket.federation_volume_msat,
            bucket.user_count,
            bucket.user_volume_msat
        ),
        (4, 1350, 1, 700),
    );

    let manifold = SeriesQuery {
        scope: Scope::Manifold,
        interval: ActivityInterval::Weekday,
        ..Default::default()
    };
    let result = load_series(&tx, &manifold, from, to, None).await?;
    assert_eq!((result.federations, result.pending_federations), (1, 0));
    let buckets = result
        .buckets
        .iter()
        .map(|b| b.bucket.as_str())
        .collect::<Vec<_>>();
    assert_eq!(buckets, ["2", "3"]);

    let selected = SeriesQuery {
        scope: Scope::Selected,
        min_guardians: Some(4),
        max_guardians: Some(4),
        ..Default::default()
    };
    let result = load_series(&tx, &selected, from, to, Some(vec![alpha.clone(), bravo])).await?;
    assert_eq!(result.federations, 1);
    assert_eq!(
        result.selected.len(),
        2,
        "Picker labels survive guardian filters"
    );
    let result = load_series(&tx, &selected, from, to, Some(Vec::new())).await?;
    assert_eq!(result.federations, 0);
    assert!(result.buckets.is_empty());

    let first = read_source_page(&tx, "", None, 1).await?;
    assert_eq!(first.page.total, 2);
    assert_eq!(first.federations[0].name.as_deref(), Some("Alpha Mint"));
    assert_eq!(first.federations[0].guardians, 4);
    let cursor = decode_cursor(first.page.next_after.as_deref().unwrap())?;
    let second = read_source_page(&tx, "", Some(cursor), 1).await?;
    assert_eq!(
        second.federations[0].name.as_deref(),
        Some("Bravo Community")
    );
    assert!(second.page.next_after.is_none());
    let filtered = read_source_page(&tx, "community", None, 1).await?;
    assert_eq!(filtered.page.total, 1);

    tx.rollback().await?;
    Ok(())
}
